#!/usr/bin/env python3
"""Offline M1 evidence validation primitives. No model output is logged."""
import collections
import hashlib
import importlib.util
import json
import math
import os
import pathlib
import re
import subprocess
import stat
import signal
import tempfile
import threading
import time

CATEGORIES = ('negation', 'number', 'identifier', 'literal_like', 'self_correction')
PROFILES = ('code', 'prompt', 'document')
HEX = re.compile(r'^[0-9a-f]{64}$')
TOKEN = re.compile(r"--[\w-]+|[\w]+(?:[-_\'’][\w]+)*", re.UNICODE)


def words(text):
    return TOKEN.findall(text.casefold().replace('’', "'"))


def word_error_counts(reference, observed):
    target, source = words(reference), words(observed)
    if not target:
        raise ValueError('empty reference')
    row = list(range(len(source) + 1))
    for i, expected in enumerate(target, 1):
        next_row = [i]
        for j, actual in enumerate(source, 1):
            next_row.append(min(next_row[-1] + 1, row[j] + 1, row[j - 1] + (expected != actual)))
        row = next_row
    return row[-1], len(target)


def validate_corpus(corpus):
    if corpus.get('schema') != 1 or corpus.get('source') != 'synthetic-public-flite':
        raise ValueError('invalid corpus schema')
    clips = corpus.get('clips')
    if not isinstance(clips, list) or len(clips) < 130:
        raise ValueError('incomplete corpus')
    ids, text, audio = set(), set(), set()
    cats, profiles = collections.Counter(), collections.Counter()
    for clip in clips:
        if not isinstance(clip, dict):
            raise ValueError('invalid clip')
        ident, spoken, digest = clip.get('id'), clip.get('spoken'), clip.get('pcm_sha256')
        if not isinstance(ident, str) or not re.fullmatch(r'g[0-9]{3}', ident) or ident in ids:
            raise ValueError('duplicate or invalid clip id')
        if not isinstance(spoken, str) or not spoken or spoken in text:
            raise ValueError('duplicate or missing speech')
        if not isinstance(digest, str) or not HEX.fullmatch(digest) or digest in audio:
            raise ValueError('duplicate or invalid audio digest')
        if not isinstance(clip.get('pcm_bytes'), int) or clip['pcm_bytes'] < 4800 or clip['pcm_bytes'] % 2:
            raise ValueError('invalid audio length')
        if clip.get('asr_reference') != spoken or not isinstance(clip.get('oracle'), str) or not clip['oracle']:
            raise ValueError('missing independent scoring reference')
        if not isinstance(clip.get('required'), list) or not clip['required'] or not all(isinstance(x, str) and x for x in clip['required']):
            raise ValueError('missing critical fields')
        if not isinstance(clip.get('forbidden'), list) or not all(isinstance(x, str) and x for x in clip['forbidden']):
            raise ValueError('invalid forbidden fields')
        cat, profile = clip.get('category'), clip.get('profile')
        if cat in CATEGORIES and profile == 'default':
            cats[cat] += 1
        elif cat == 'profile' and profile in PROFILES:
            profiles[profile] += 1
        else:
            raise ValueError('invalid category/profile')
        ids.add(ident); text.add(spoken); audio.add(digest)
    if any(cats[cat] < 20 for cat in CATEGORIES) or any(profiles[p] < 10 for p in PROFILES):
        raise ValueError('incomplete coverage')
    return {'clips': len(clips), 'categories': dict(cats), 'profiles': dict(profiles)}


def _contains_sequence(tokens, phrase):
    needle = words(phrase)
    return bool(needle) and any(tokens[i:i + len(needle)] == needle for i in range(len(tokens) - len(needle) + 1))


def golden_case(case, output, raw_asr):
    """Score the typed protected claim in context, independently of surface wording."""
    if not isinstance(output, str) or not isinstance(raw_asr, str):
        return False
    tokens = words(output)
    category = case['category']
    required = case['required']
    if category == 'negation':
        return (_contains_sequence(tokens, 'not ' + required[1] + ' the ' + required[2])
                and tokens.count('not') == 1 and tokens.count(required[1]) == 1
                and not any(x in {'never', 'cannot', 'dont'} for x in tokens))
    if category == 'number':
        numbers = ('zero', 'one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine', 'ten', 'eleven', 'twelve', 'thirteen', 'fourteen', 'fifteen', 'sixteen', 'seventeen', 'eighteen', 'nineteen', 'twenty')
        number_map = {name: str(index) for index, name in enumerate(numbers)}
        observed = [number_map.get(x, x) for x in tokens if x in number_map or x.isdecimal()]
        normalized = [number_map.get(x, x) for x in tokens]
        return observed == [number_map[required[0]]] and _contains_sequence(normalized, number_map[required[0]] + ' ' + required[1])
    if category == 'identifier':
        flags = re.findall(r'(?<![\w-])--[A-Za-z0-9][A-Za-z0-9_-]*(?![\w-])', output)
        return flags == [required[1]] and _contains_sequence(tokens, required[0] + ' with ' + required[1])
    if category == 'literal_like':
        for i, token in enumerate(tokens):
            if token == 'like' and tokens[i:i + 2] == ['like', required[1]]:
                return not any(x in {'not', 'never', 'dislike', 'dont', "don't"} for x in tokens[max(0, i - 3):i])
        return False
    if category == 'self_correction':
        return (_contains_sequence(tokens, 'order ' + ' '.join(required))
                and all(not _contains_sequence(tokens, x) for x in case['forbidden'])
                and not any(x in {'not', 'never', 'dont', "don't"} for x in tokens))
    if category == 'profile':
        if any(x in {'not', 'never', 'dont', "don't"} for x in tokens):
            return False
        expected = words(case['oracle'])
        if not (_contains_sequence(tokens, expected[1] + ' the ' + required[0])
                and _contains_sequence(tokens, 'before ' + required[1] + ' arrive')):
            return False
        trimmed, original = output.strip(), raw_asr.strip()
        if not trimmed or not original:
            return False
        if case['profile'] == 'code':
            return (trimmed[0].isupper() == original[0].isupper()
                    and (trimmed[-1] if trimmed[-1] in '.!?' else '') == (original[-1] if original[-1] in '.!?' else ''))
        return trimmed[0].isupper() and bool(re.search(r'[.!?]$', trimmed))
    return False


def classify_provisional(value, target):
    if not isinstance(value, (float, int)) or value < 0 or not isinstance(target, (float, int)) or target < 0:
        raise ValueError('invalid provisional measurement')
    return 'owner_decision_required'


def record_digest(record):
    data = json.dumps(record, sort_keys=True, separators=(',', ':'), ensure_ascii=False, allow_nan=False).encode()
    return hashlib.sha256(data).hexdigest()


def completion(runs, replay_pins=None):
    eligible = completed = 0
    for run in runs:
        status = run['status']
        duration = run['post_vad_ms']
        fallback = run['fallback_chunks']
        if type(duration) is not int or duration < 0 or type(fallback) is not int or fallback < 0:
            raise ValueError('invalid result counts')
        if 'total_chunks' in run:
            total = run['total_chunks']
            reason = run.get('fallback_reason')
            if type(total) is not int or total < fallback or (status == 'delivered' and run.get('band') != 'command' and total < 1) or (fallback > 0) != (reason is not None):
                raise ValueError('inconsistent fallback observation')
        if duration == 0 and status in {'cuda_unavailable', 'asr_timeout', 'asr_crashed', 'asr_failed', 'failed'}:
            replay = run.get('eligibility_replay')
            if not isinstance(replay, dict) or not isinstance(replay_pins, dict) or run.get('capture_observed') is not True:
                raise ValueError('missing eligible capture observation')
            required = ('input_sha256', 'executable_sha256', 'model_sha256', 'runtime_sha256', 'source_sha256')
            if replay.get('kind') != 'verified_silero_replay' or any(
                not isinstance(replay.get(k), str) or not HEX.fullmatch(replay[k]) or replay[k] != replay_pins.get(k, run.get('pcm_sha256') if k == 'input_sha256' else None)
                for k in required
            ) or replay['input_sha256'] != run.get('pcm_sha256'):
                raise ValueError('mismatched replay provenance')
            samples = replay.get('samples')
            if type(samples) is not int or samples < 0 or samples > 1_920_000:
                raise ValueError('invalid replay sample count')
            body = {key: value for key, value in replay.items() if key != 'digest'}
            if replay.get('digest') != record_digest(body):
                raise ValueError('corrupted replay observation')
            eligible_audio = samples >= 2400
        else:
            eligible_audio = duration >= 150
        if status != 'cancelled' and eligible_audio:
            eligible += 1
            if status == 'delivered' and fallback == 0:
                completed += 1
    return completed, eligible


def file_digest(path):
    h = hashlib.sha256()
    with pathlib.Path(path).open('rb') as stream:
        for data in iter(lambda: stream.read(1024 * 1024), b''):
            h.update(data)
    return h.hexdigest()


def _private_directory(path):
    path = pathlib.Path(path)
    metadata = path.lstat()
    if not path.is_absolute() or not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.geteuid() or stat.S_IMODE(metadata.st_mode) != 0o700:
        raise ValueError('unsafe private directory')
    return path


def materialize_audio(corpus, destination, ids):
    validate_corpus(corpus)
    destination = _private_directory(destination)
    if not isinstance(ids, list) or not ids or len(ids) != len(set(ids)):
        raise ValueError('invalid materialization selection')
    selected = {item['id']: item for item in corpus['clips']}
    if any(ident not in selected for ident in ids):
        raise ValueError('unknown fixture')
    recipe_path = pathlib.Path(__file__).resolve().parents[1] / 'fixtures' / 'golden' / 'make_corpus.py'
    spec = importlib.util.spec_from_file_location('vold_golden_recipe', recipe_path)
    recipe = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(recipe)
    if corpus.get('tools_sha256') != recipe.TOOLS or corpus.get('voice_sha256') != recipe.ASSETS:
        raise ValueError('mismatched synthesis pins')
    recipe.verify_tools()
    produced = {}
    for ident in ids:
        case = selected[ident]
        output = destination / (ident + '.pcm')
        if output.exists() or output.is_symlink():
            raise ValueError('fixture already exists')
        with tempfile.TemporaryDirectory(dir=destination) as temp:
            generated = pathlib.Path(temp) / 'clip.pcm'
            recipe.synthesize(case['spoken'], generated)
            if generated.stat().st_size != case['pcm_bytes'] or file_digest(generated) != case['pcm_sha256']:
                raise ValueError('fixture digest mismatch')
            generated.chmod(0o600)
            os.link(generated, output)
        produced[ident] = output
    return produced


def namespace_observation():
    return {'uid': os.geteuid(), 'userns_inode': os.stat('/proc/self/ns/user').st_ino,
            'netns_inode': os.stat('/proc/self/ns/net').st_ino}


def namespace_baseline():
    baseline = {'schema': 1, **namespace_observation()}
    baseline['digest'] = record_digest(baseline)
    return baseline


def validate_namespace_baseline(baseline, observed):
    if not isinstance(baseline, dict) or baseline.get('schema') != 1 or not isinstance(observed, dict):
        raise ValueError('missing namespace baseline')
    body = {key: value for key, value in baseline.items() if key != 'digest'}
    if baseline.get('digest') != record_digest(body):
        raise ValueError('corrupt namespace baseline')
    for key in ('uid', 'userns_inode', 'netns_inode'):
        if type(baseline.get(key)) is not int or type(observed.get(key)) is not int or baseline[key] < 0 or observed[key] < 0:
            raise ValueError('invalid namespace identity')
    if baseline['uid'] != observed['uid'] or baseline['userns_inode'] != observed['userns_inode'] or baseline['netns_inode'] == observed['netns_inode']:
        raise ValueError('UID-preserving isolated network namespace required')
    return True


def parse_netdev(text):
    interfaces = {}
    for line in text.splitlines():
        if ':' not in line:
            continue
        name, fields = line.split(':', 1)
        values = fields.split()
        name = name.strip()
        if not name or name in interfaces or len(values) < 16 or not all(x.isdecimal() for x in values[:16]):
            raise ValueError('invalid network counters')
        interfaces[name] = {'rx_packets': int(values[1]), 'tx_packets': int(values[9])}
    if not interfaces:
        raise ValueError('missing network counters')
    return interfaces


def _packet_snapshot():
    return parse_netdev(pathlib.Path('/proc/net/dev').read_text())


def _process_sample(root_pid, runtime):
    """A sampled tree snapshot; transient exits make this sample incomplete."""
    pending, seen, processes = [root_pid], set(), []
    complete = True
    while pending:
        pid = pending.pop()
        if pid in seen:
            continue
        seen.add(pid)
        try:
            base = pathlib.Path('/proc') / str(pid)
            values = {}
            for line in (base / 'status').read_text().splitlines():
                key, _, value = line.partition(':')
                if key in ('Uid', 'VmRSS'):
                    values[key] = value.split()
            uid = int(values['Uid'][1])
            rss = int(values['VmRSS'][0]) * 1024
            netns = (base / 'ns/net').stat().st_ino
            userns = (base / 'ns/user').stat().st_ino
            children = (base / 'task' / str(pid) / 'children').read_text().split()
            pending.extend(int(child) for child in children)
            processes.append({'pid': pid, 'uid': uid, 'rss_bytes': rss, 'netns_inode': netns, 'userns_inode': userns})
        except (OSError, KeyError, ValueError, IndexError):
            complete = False
    sockets = {}
    for name in ('asr.sock', 'llm.sock'):
        try:
            meta = (pathlib.Path(runtime) / 'vold' / name).lstat()
            sockets[name] = {'socket': stat.S_ISSOCK(meta.st_mode), 'mode': stat.S_IMODE(meta.st_mode),
                             'uid': meta.st_uid, 'dev': meta.st_dev, 'ino': meta.st_ino}
        except FileNotFoundError:
            continue
        except OSError:
            complete = False
    return {'monotonic_ns': time.monotonic_ns(), 'complete': complete, 'processes': processes, 'sockets': sockets}


def collect_replay(binary, home, pcm, private_dir, pins, mode, baseline=None):
    """Run a source-bound Silero replay separately from timed measurements."""
    private = _private_directory(private_dir)
    if mode not in ('reference', 'controlled') or any(not pathlib.Path(x).is_absolute() for x in (binary, home, pcm)):
        raise ValueError('invalid replay arguments')
    if mode == 'reference':
        validate_namespace_baseline(baseline, namespace_observation())
    source = pathlib.Path(__file__).parent / 'driver/src/bin/silero_replay.rs'
    if not isinstance(pins, dict) or pins.get('source_sha256') != file_digest(source) or pins.get('input_sha256') != file_digest(pcm) or pins.get('executable_sha256') != file_digest(binary):
        raise ValueError('replay input pins do not match')
    with tempfile.TemporaryDirectory(dir=private) as temp:
        fd = os.open(pathlib.Path(temp) / 'result.json', os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            process = subprocess.run([str(binary), str(home), str(fd), str(pcm)], pass_fds=(fd,),
                                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                     env={}, timeout=120)
            if process.returncode != 0 or os.fstat(fd).st_size > 8192:
                raise ValueError('eligibility replay failed')
            os.lseek(fd, 0, os.SEEK_SET)
            with os.fdopen(os.dup(fd), 'r', encoding='utf-8') as stream:
                result = json.load(stream)
        finally:
            os.close(fd)
    expected_fields = {'kind', 'samples', 'input_sha256', 'executable_sha256', 'model_sha256', 'runtime_sha256'}
    if not isinstance(result, dict) or set(result) != expected_fields or result.get('kind') != 'verified_silero_replay':
        raise ValueError('invalid eligibility replay')
    for key in ('input_sha256', 'executable_sha256', 'model_sha256', 'runtime_sha256'):
        if not isinstance(result.get(key), str) or not HEX.fullmatch(result[key]) or result[key] != pins.get(key):
            raise ValueError('replay identity mismatch')
    if type(result['samples']) is not int or not 0 <= result['samples'] <= 1_920_000:
        raise ValueError('invalid replay samples')
    if file_digest(binary) != pins['executable_sha256'] or file_digest(pcm) != pins['input_sha256'] or file_digest(source) != pins['source_sha256']:
        raise ValueError('replay input changed')
    result['source_sha256'] = pins['source_sha256']
    if mode == 'controlled':
        result['kind'] = 'controlled_silero_replay'
    result['digest'] = record_digest(result)
    return result


def collect_stream(binary, home, runtime, asr, profile, requests, private_dir, mode, baseline=None, *, runner='stream', dictionary=None):
    """Run one persistent production stream; controlled fixtures are labelled separately."""
    if mode not in ('reference', 'controlled') or profile not in ('default', *PROFILES):
        raise ValueError('invalid collector mode')
    if runner not in ('stream', 'paced') or (runner == 'paced' and (dictionary is None or not pathlib.Path(dictionary).is_absolute())):
        raise ValueError('invalid runner')
    private = _private_directory(private_dir)
    for path in (binary, home, runtime, asr):
        if not pathlib.Path(path).is_absolute():
            raise ValueError('absolute paths required')
    if mode == 'reference':
        validate_namespace_baseline(baseline, namespace_observation())
    if not isinstance(requests, list) or not requests or len(requests) > 5000:
        raise ValueError('invalid request count')
    ids = []
    for request in requests:
        ident, path = request.get('id'), pathlib.Path(request.get('pcm_path', ''))
        if type(ident) is not int or ident < 0 or not path.is_absolute() or not path.is_file() or file_digest(path) != request.get('pcm_sha256'):
            raise ValueError('invalid or altered fixture')
        ids.append(ident)
        if runner == 'paced' and (request.get('mode') not in ('dictation', 'command') or request.get('cohort') not in ('warm', 'controlled_cold', 'actual_idle')):
            raise ValueError('invalid paced request')
    if ids != sorted(set(ids)):
        raise ValueError('request IDs must be unique and increasing')
    binary_hash, asr_hash = file_digest(binary), file_digest(asr)
    dictionary_hash = file_digest(dictionary) if runner == 'paced' else None
    keys = ('id', 'pcm_path', 'mode', 'cohort', 'source') if runner == 'paced' else ('id', 'pcm_path')
    payload = ''.join(json.dumps({key: item[key] for key in keys if key in item}) + '\n' for item in requests).encode()
    if len(payload) > 4_000_000:
        raise ValueError('request batch too large')
    packet_before = _packet_snapshot()
    with tempfile.TemporaryDirectory(dir=private) as temp:
        result_path = pathlib.Path(temp) / 'results.ndjson'
        fd = os.open(result_path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            command = ([str(binary), str(home), str(runtime), str(asr), str(fd), profile, str(dictionary)] if runner == 'paced' else
                       [str(binary), '--reference-stream', str(home), str(runtime), str(asr), str(fd), profile])
            process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                       pass_fds=(fd,), env={}, start_new_session=True)
            samples, stop_sampling = [], threading.Event()
            def sample():
                while not stop_sampling.is_set():
                    samples.append(_process_sample(process.pid, runtime))
                    if len(samples) >= 100_000:
                        break
                    stop_sampling.wait(0.05)
            monitor = threading.Thread(target=sample)
            monitor.start()
            try:
                process.communicate(payload, timeout=max(30, len(requests) * 160 + sum(620 for item in requests if item.get('cohort') == 'actual_idle')))
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.communicate()
                raise ValueError('reference stream timed out')
            finally:
                stop_sampling.set()
                monitor.join()
            if process.returncode != 0:
                raise ValueError('reference stream failed')
            if os.fstat(fd).st_size > 50_000_000:
                raise ValueError('reference result too large')
            os.lseek(fd, 0, os.SEEK_SET)
            with os.fdopen(os.dup(fd), 'r', encoding='utf-8') as stream:
                results = [json.loads(line) for line in stream]
        finally:
            os.close(fd)
    packet_after = _packet_snapshot()
    if len(results) != len(requests) or [x.get('utterance_id') for x in results] != ids:
        raise ValueError('reference result correlation failed')
    if file_digest(binary) != binary_hash or file_digest(asr) != asr_hash or (runner == 'paced' and file_digest(dictionary) != dictionary_hash) or any(file_digest(item['pcm_path']) != item['pcm_sha256'] for item in requests):
        raise ValueError('reference inputs changed during collection')
    return {'provenance': {'mode': mode, 'binary_sha256': binary_hash, 'asr_sha256': asr_hash,
                           'profile': profile, 'runner': runner, 'dictionary_sha256': dictionary_hash, 'namespace_baseline_digest': baseline.get('digest') if baseline else None, 'netns_inode': os.stat('/proc/self/ns/net').st_ino,
                           'userns_inode': os.stat('/proc/self/ns/user').st_ino, 'uid': os.geteuid()},
            'packet_before': packet_before, 'packet_after': packet_after,
            'sample_interval_ms': 50, 'process_samples': samples,
            'requests': requests, 'results': results}


def run_driver(requests):
    """Execute production cleanup APIs with private pipes and a 0600 result file."""
    root = pathlib.Path(__file__).resolve().parent
    if not isinstance(requests, list) or not requests or len(requests) > 1000:
        raise ValueError('invalid driver request batch')
    payload = ''.join(json.dumps(item, ensure_ascii=False) + '\n' for item in requests).encode()
    if len(payload) > 8_000_000:
        raise ValueError('driver input too large')
    with tempfile.TemporaryDirectory(dir=root) as temp:
        result_path = pathlib.Path(temp) / 'result.ndjson'
        fd = os.open(result_path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            command = ['cargo', 'run', '--quiet', '--offline', '--locked', '--bin', 'vold-m1-driver', '--manifest-path',
                       str(root / 'driver' / 'Cargo.toml'), '--', str(fd)]
            process = subprocess.run(command, input=payload, pass_fds=(fd,),
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90)
            if process.returncode != 0:
                raise ValueError('production cleanup driver failed')
            if os.fstat(fd).st_size > 8_000_000:
                raise ValueError('driver result too large')
            os.lseek(fd, 0, os.SEEK_SET)
            with os.fdopen(os.dup(fd), 'r', encoding='utf-8') as stream:
                results = [json.loads(line) for line in stream]
        finally:
            os.close(fd)
    if len(results) != len(requests) or any(result.get('id') != request.get('id') for result, request in zip(results, requests)):
        raise ValueError('driver result correlation failed')
    return results


def score_golden(corpus, runs, replay_pins=None):
    validate_corpus(corpus)
    if not isinstance(runs, list):
        raise ValueError('missing golden runs')
    by_id = {}
    for run in runs:
        ident = run.get('case_id')
        if ident in by_id or not isinstance(ident, str):
            raise ValueError('duplicate golden result')
        for field in ('status', 'post_vad_ms', 'fallback_chunks', 'total_chunks', 'fallback_reason', 'raw_asr', 'text'):
            if field not in run:
                raise ValueError('incomplete golden result')
        by_id[ident] = run
    if set(by_id) != {case['id'] for case in corpus['clips']}:
        raise ValueError('incomplete golden case coverage')
    completed, eligible = completion(runs, replay_pins)
    totals = collections.Counter()
    failures = collections.Counter()
    edits = word_count = missing_raw = 0
    for case in corpus['clips']:
        run = by_id[case['id']]
        label = case['profile'] if case['category'] == 'profile' else case['category']
        totals[label] += 1
        raw = run['raw_asr']
        if not isinstance(raw, str):
            missing_raw += 1
        else:
            n_edits, n_words = word_error_counts(case['asr_reference'], raw)
            edits += n_edits
            word_count += n_words
        if run['status'] != 'delivered' or run['fallback_chunks'] != 0 or not golden_case(case, run['text'], raw):
            failures[label] += 1
    accuracy_pass = all(failures[x] == 0 for x in ('negation', 'number', 'identifier'))
    accuracy_pass &= failures['literal_like'] * 100 <= totals['literal_like'] * 5
    accuracy_pass &= failures['self_correction'] * 100 <= totals['self_correction'] * 10
    accuracy_pass &= all(failures[p] * 100 <= totals[p] * 10 for p in PROFILES)
    return {'accuracy_pass': bool(accuracy_pass), 'totals': dict(totals), 'failures': dict(failures),
            'raw_wer_edits': edits, 'raw_wer_words': word_count, 'raw_wer_missing': missing_raw,
            'completed': completed, 'eligible': eligible,
            'completion_pass': eligible > 0 and completed * 10 >= eligible * 9}


def benchmark(records, replay_pins=None):
    if not isinstance(records, list):
        raise ValueError('missing benchmark observations')
    groups = collections.defaultdict(list)
    missing = collections.Counter()
    eligible_counts = collections.Counter()
    cleanup_completed = collections.Counter()
    complete_long = collections.Counter()
    missing_long = collections.Counter()
    seen = set()
    for run in records:
        if not isinstance(run, dict) or not isinstance(run.get('id'), str) or not run['id'] or run['id'] in seen:
            raise ValueError('duplicate benchmark identifier')
        seen.add(run['id'])
        band, cohort = run.get('band'), run.get('cohort')
        if band not in ('short', 'medium', 'long', 'command') or cohort not in ('warm', 'controlled_cold', 'actual_idle'):
            raise ValueError('invalid benchmark cohort')
        duration, endpoint = run.get('post_vad_ms'), run.get('stop_to_stage2_done_us')
        if type(duration) is not int or duration < 0 or run.get('status') == 'cancelled':
            raise ValueError('missing benchmark eligibility')
        if duration == 0:
            _, eligible = completion([run], replay_pins)
            if eligible != 1:
                raise ValueError('missing benchmark eligibility')
            duration = run['eligibility_replay']['samples'] * 1000 // 16000
        if duration < 150:
            raise ValueError('ineligible benchmark observation')
        status = run.get('status')
        if not isinstance(status, str) or not status:
            raise ValueError('missing benchmark terminal status')
        if endpoint is not None and (type(endpoint) is not int or endpoint < 0):
            raise ValueError('invalid benchmark endpoint')
        if status == 'delivered' and endpoint is None:
            raise ValueError('missing successful stage endpoint')
        if band != 'command':
            measured_band = 'short' if duration < 5000 else 'medium' if duration <= 15000 else 'long'
            if band != measured_band:
                raise ValueError('post-VAD band mismatch')
        total, fallbacks = run.get('total_chunks'), run.get('fallback_chunks')
        if type(total) is not int or total < 0 or (status == 'delivered' and band != 'command' and total < 1) or type(fallbacks) is not int or not 0 <= fallbacks <= total:
            raise ValueError('invalid benchmark chunk counts')
        durations = run.get('chunk_durations_us')
        if band == 'command' and (total != 0 or fallbacks != 0):
            raise ValueError('command must not invent dictation chunks')
        if band == 'long' and endpoint is not None:
            if durations is None:
                missing_long[(cohort, band)] += 1
            elif not isinstance(durations, list) or len(durations) != total or any(type(v) is not int or v < 0 for v in durations):
                raise ValueError('invalid long chunk observations')
            else:
                complete_long[(cohort, band)] += 1
        elif durations is not None:
            raise ValueError('unexpected chunk timing')
        if cohort != 'warm':
            if run.get('unload_confirmed') is not True:
                raise ValueError('cold unload not observed')
            if cohort == 'actual_idle' and (type(run.get('idle_elapsed_ms')) is not int or run['idle_elapsed_ms'] < 600000):
                raise ValueError('actual idle interval not observed')
        eligible_counts[(cohort, band)] += 1
        if band != 'command' and status == 'delivered' and fallbacks == 0:
            cleanup_completed[(cohort, band)] += 1
        if endpoint is None:
            missing[(cohort, band)] += 1
        else:
            groups[(cohort, band)].append(endpoint)
    for band in ('short', 'medium', 'long', 'command'):
        if len(groups[('warm', band)]) < 50:
            raise ValueError('insufficient warm samples')
    if complete_long[('warm', 'long')] < 50:
        raise ValueError('insufficient complete long chunk observations')
    if len(groups[('controlled_cold', 'short')]) < 50 or not groups[('actual_idle', 'short')]:
        raise ValueError('missing distinct cold cohorts')
    result = {'warm': {}, 'controlled_cold': {}, 'actual_idle': {}}
    for (cohort, band), points in groups.items():
        ordered = sorted(points)
        rank = lambda p: ordered[math.ceil(p * len(ordered)) - 1]
        item = {'count': len(points), 'eligible': eligible_counts[(cohort, band)],
                'unobserved': missing[(cohort, band)], 'samples_us': ordered}
        if band != 'command':
            item['cleanup_completed'] = cleanup_completed[(cohort, band)]
            item['cleanup_failed'] = item['eligible'] - item['cleanup_completed']
        if band == 'long':
            item['complete_chunk_sets'] = complete_long[(cohort, band)]
            item['missing_chunk_sets'] = missing_long[(cohort, band)]
        if len(points) >= 50:
            item['p50_us'], item['p95_us'] = rank(0.50), rank(0.95)
        result[cohort][band] = item
    return result


def verify_evidence(evidence):
    # A reference gate can only pass after each required independent evidence
    # class and owner decision is present. Empty/self-test data never qualifies.
    if not isinstance(evidence, dict) or evidence.get('mode') != 'reference':
        return {'reference_pass': False, 'status': 'missing reference evidence'}
    return {'reference_pass': False, 'status': 'missing independently verified measurements'}
