#!/usr/bin/env python3
"""Offline M1 evidence validation primitives. No model output is logged."""
import collections
import bisect
import hashlib
import importlib.util
import json
import math
import os
import pathlib
import re
import selectors
import subprocess
import stat
import signal
import socket
import tempfile
import threading
import time
import tomllib
import unicodedata
import xml.etree.ElementTree as ET

CATEGORIES = ('negation', 'number', 'identifier', 'literal_like', 'self_correction')
PROFILES = ('code', 'prompt', 'document')
HEX = re.compile(r'^[0-9a-f]{64}$')
TOKEN = re.compile(r"--[\w-]+|[\w]+(?:[-_\'’][\w]+)*", re.UNICODE)
AT34_TRANSCRIPT = ' '.join(['word'] * 450)
AT34_FIXTURE_SHA256 = '7a9d524556ddf66fb0a5f4ce03f6198c2a852cb95188b3c37f9c0fc4a8cc0acd'
AT34_TOKEN_PROOF_SHA256 = '9a3e6a62c3ea971d9cc6346dc5159ecc242bc50ec3966479f8e0abec40bfb216'
MANIFEST_TIMEOUT = 5
MAX_EVIDENCE_BYTES = 128_000_000


def read_bounded_evidence(path, limit=MAX_EVIDENCE_BYTES):
    with open(path, 'rb') as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError('oversized evidence')
    return json.loads(data)

CPU_LLAMA_NAMES = frozenset(('qwen-cleanup', 'llama-server', 'libggml-base.so.0', 'libggml-cpu.so.0',
    'libggml.so.0', 'libllama-common.so.0', 'libllama-server-impl.so', 'libllama.so.0', 'libmtmd.so.0'))
CUDA_REQUIRED = CPU_LLAMA_NAMES | frozenset(('libggml-cuda.so.0', 'libcudart.so.13', 'libcublas.so.13', 'libcublasLt.so.13'))


def _manifest_rows(document):
    if len(document) > 1024 * 1024:
        raise ValueError('manifest too large')
    rows = tomllib.loads(document.decode('utf-8'))['artifacts']
    if not isinstance(rows, list) or not rows:
        raise ValueError('empty manifest')
    names, filenames = set(), set()
    for row in rows:
        if set(row) != {'name', 'filename', 'revision', 'runtime_version', 'sha256'}:
            raise ValueError('invalid manifest row')
        if (not all(isinstance(row[k], str) and row[k].strip() for k in row) or
            not re.fullmatch(r'[0-9a-fA-F]{64}', row['sha256']) or
            pathlib.PurePosixPath(row['filename']).name != row['filename'] or row['filename'] in ('.', '..') or
            '\x00' in row['filename'] or row['name'] in names or row['filename'] in filenames):
            raise ValueError('invalid manifest artifact')
        names.add(row['name']); filenames.add(row['filename'])
    return rows


def compose_cuda_manifest(base, overlay):
    extra = _manifest_rows(overlay)
    if not CUDA_REQUIRED.issubset({row['name'] for row in extra}):
        raise ValueError('incomplete CUDA profile')
    result = b''
    for block in base.split(b'[[artifacts]]')[1:]:
        row = b'[[artifacts]]' + block
        if _manifest_rows(row)[0]['name'] not in CPU_LLAMA_NAMES:
            result += row
    result += overlay
    _manifest_rows(result)
    return result


def selected_manifest(profile):
    root = pathlib.Path(__file__).resolve().parents[2]
    base = (root / 'models/reference-models.toml').read_bytes()
    if profile == 'cpu':
        _manifest_rows(base)
        return base
    if profile == 'cuda':
        return compose_cuda_manifest(base, (root / 'models/qwen-cuda-overlay.toml').read_bytes())
    raise ValueError('invalid model profile')


def check_embedded_manifest(voldctl, profile):
    expected = selected_manifest(profile)
    args = ['models', 'manifest'] + (['--cuda-qwen-1.5b'] if profile == 'cuda' else [])
    deadline = time.monotonic() + MANIFEST_TIMEOUT
    process = subprocess.Popen([str(voldctl), *args], env={}, stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                               start_new_session=True, bufsize=0)
    reaped = False
    try:
        output = bytearray()
        with selectors.DefaultSelector() as selector:
            selector.register(process.stdout, selectors.EVENT_READ)
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not selector.select(remaining):
                    raise ValueError('embedded manifest deadline')
                chunk = os.read(process.stdout.fileno(), len(expected) + 1 - len(output))
                if not chunk:
                    break
                output.extend(chunk)
                if len(output) > len(expected):
                    raise ValueError('embedded manifest too large')
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise ValueError('embedded manifest deadline')
        try:
            result = process.wait(timeout=remaining)
            reaped = True
        except subprocess.TimeoutExpired as error:
            raise ValueError('embedded manifest deadline') from error
        if result != 0 or output != expected:
            raise ValueError('embedded manifest mismatch')
        return expected
    finally:
        process.stdout.close()
        if not reaped:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()


def at34_token_count(transcript, artifacts, proof):
    """Use the owner's independent pinned-tokenizer observation for this exact fixture."""
    if not isinstance(transcript, str) or hashlib.sha256(transcript.encode()).hexdigest() != AT34_FIXTURE_SHA256:
        raise ValueError('AT-34c fixture mismatch')
    if not isinstance(proof, bytes) or hashlib.sha256(proof).hexdigest() != AT34_TOKEN_PROOF_SHA256:
        raise ValueError('AT-34c tokenizer observation mismatch')
    model = [item for item in artifacts if item.get('name') == 'qwen-cleanup']
    server = [item for item in artifacts if item.get('name') == 'llama-server']
    revision = 'e2d2c0d6aa9b996d5d3a3c1d5e24c8c19728bb3d'
    if (len(model) != 1 or model[0].get('sha256') != '74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db' or
        model[0].get('runtime_version') != 'llama.cpp-' + revision or len(server) != 1 or
        server[0].get('revision') != revision or server[0].get('sha256') != 'e307a96ff4d51728b0073424827a720c9c4955e48a3abac727051b850b4bd3ea'):
        raise ValueError('AT-34c tokenizer pins changed')
    if not re.fullmatch(rb'production_llama_launch=pass socket=0600 tokens=450 ready_ms=[0-9]+ child_reaped=true\nat34c_fixture_sha256=' + AT34_FIXTURE_SHA256.encode() + rb'\n', proof):
        raise ValueError('invalid AT-34c tokenizer observation')
    return 450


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
        numbers = ('zero', 'one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine', 'ten', 'eleven', 'twelve', 'thirteen', 'fourteen', 'fifteen', 'sixteen', 'seventeen', 'eighteen', 'nineteen', 'twenty')
        number_map = {name: str(index) for index, name in enumerate(numbers)}
        normalized = [number_map.get(x, x) for x in tokens]
        req = ' '.join(number_map.get(x, x) for x in required)
        forb = [' '.join(number_map.get(x, x) for x in words(item)) for item in case['forbidden']]
        return (_contains_sequence(normalized, 'order ' + req)
                and all(not _contains_sequence(normalized, x) for x in forb)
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
        if run.get('capture_observed') is False:
            if duration != 0 or status == 'delivered' or 'eligibility_replay' in run:
                raise ValueError('invalid uncaptured result')
            continue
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


def completion_report(keyed_runs, replay_pins=None):
    """Count each observed dictation once; caller keys by collection and ID."""
    if not isinstance(keyed_runs, dict):
        raise ValueError('invalid completion observations')
    rows = [row for row in keyed_runs.values() if row.get('band') != 'command' and row.get('cohort') != 'prime']
    completed, eligible = completion(rows, replay_pins)
    cohorts = {}
    for cohort in ('warm', 'controlled_cold', 'actual_idle', 'golden'):
        subset = [row for row in rows if (row.get('cohort') or 'golden') == cohort]
        c, n = completion(subset, replay_pins)
        cohorts[cohort] = {'completed': c, 'eligible': n}
    return {'completed': completed, 'eligible': eligible, 'pass': eligible > 0 and completed * 10 >= eligible * 9,
            'per_cohort': cohorts}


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


def host_identity():
    cpuinfo = pathlib.Path('/proc/cpuinfo').read_text()
    models = [line.partition(':')[2].strip() for line in cpuinfo.splitlines() if line.startswith('model name')]
    if not models or any(model != models[0] for model in models):
        raise ValueError('CPU identity unavailable')
    boot_id = pathlib.Path('/proc/sys/kernel/random/boot_id').read_text().strip()
    if not re.fullmatch(r'[0-9a-f-]{36}', boot_id):
        raise ValueError('boot identity unavailable')
    return {'cpu_model': models[0], 'boot_id': boot_id}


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


def parse_gpu_xml(text, gpu_uuid):
    try:
        root = ET.fromstring(text)
        devices = root.findall('gpu')
        if len(devices) != 1 or devices[0].findtext('uuid') != gpu_uuid:
            raise ValueError('GPU identity mismatch')
        gpu = devices[0]
        def size(value):
            match = re.fullmatch(r'\s*(\d+)\s+MiB\s*', value or '')
            if not match: raise ValueError('missing GPU memory')
            return int(match.group(1)) * 1048576
        device_bytes = size(gpu.findtext('fb_memory_usage/used'))
        processes = {}
        for process in gpu.findall('processes/process_info'):
            pid = process.findtext('pid')
            if not pid or not pid.isdecimal() or int(pid) <= 0 or pid in processes:
                raise ValueError('invalid GPU process')
            processes[pid] = size(process.findtext('used_memory'))
        if gpu.find('processes') is None:
            raise ValueError('missing GPU process list')
        product = gpu.findtext('product_name')
        if not product: raise ValueError('missing GPU product')
        return {'device_bytes': device_bytes, 'process_bytes': processes, 'product_name': product}
    except ET.ParseError as error:
        raise ValueError('invalid GPU observation') from error


def sample_gpu(binary, gpu_uuid):
    start = time.monotonic_ns()
    result = subprocess.run([str(binary), '-i', gpu_uuid, '-q', '-x'], env={},
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=5)
    end = time.monotonic_ns()
    if result.returncode != 0 or len(result.stdout) > 2_000_000:
        raise ValueError('GPU observation failed')
    return {'start_ns': start, 'end_ns': end, **parse_gpu_xml(result.stdout, gpu_uuid)}


def _terminated_process(fields, start_ticks):
    return fields[0] == 'Z' and int(fields[17]) == 1 and int(fields[19]) == start_ticks


def _exiting_child(base, pid, start_ticks, uid):
    """Prove every task of a known zombie-led group has left userspace."""
    def stat_fields(path, expected_pid):
        head, tail = path.read_text().rsplit(')', 1)
        if int(head.split('(', 1)[0]) != expected_pid: raise ValueError('task identity changed')
        return tail.split()
    try:
        leader = stat_fields(base / 'stat', pid)
        count = int(leader[17])
        if leader[0] != 'Z' or int(leader[19]) != start_ticks or count < 2: return False
        task_dir = base / 'task'
        tids = {int(task.name) for task in task_dir.iterdir()}
        if len(tids) != count or pid not in tids: return False
        identities = {}
        for tid in tids:
            task = task_dir / str(tid)
            fields = stat_fields(task / 'stat', tid)
            if not int(fields[6]) & 0x4: return False  # PF_EXITING
            identities[tid] = int(fields[19])
            status = dict(line.partition(':')[::2] for line in (task / 'status').read_text().splitlines() if ':' in line)
            if int(status['Tgid']) != pid or int(status['Uid'].split()[1]) != uid: return False
            memory = (task / 'statm').read_text().split()
            if len(memory) != 7 or any(int(value) != 0 for value in memory): return False
            if (task / 'children').read_text().split(): return False
        if {int(task.name) for task in task_dir.iterdir()} != tids: return False
        for tid in tids:
            fields = stat_fields(task_dir / str(tid) / 'stat', tid)
            if int(fields[19]) != identities[tid] or not int(fields[6]) & 0x4: return False
        final = stat_fields(base / 'stat', pid)
        return final[0] == 'Z' and int(final[19]) == start_ticks and int(final[17]) == count
    except (OSError, KeyError, ValueError, IndexError):
        return False


def _process_sample(root_pid, runtime, known=None, metadata=None, exiting=None):
    """A sampled tree snapshot; transient exits make this sample incomplete."""
    started_ns = time.monotonic_ns()
    pending, seen, processes = [root_pid], set(), []
    complete, terminal, root_missing = True, False, False
    observed = {}
    def classify_exit(pid, fields):
        if known is None or pid not in known or fields[0] != 'Z' or int(fields[19]) != known[pid]:
            return False, None
        if pid != root_pid and metadata is not None and pid in metadata:
            if exiting is not None and pid in exiting and _terminated_process(fields, known[pid]):
                return True, {**metadata[pid], 'rss_bytes': 0}
            if _exiting_child(pathlib.Path('/proc') / str(pid), pid, known[pid], metadata[pid]['uid']):
                if exiting is not None: exiting.add(pid)
                return True, {**metadata[pid], 'rss_bytes': 0}
        return _terminated_process(fields, known[pid]), None
    while pending:
        pid = pending.pop()
        if pid in seen:
            continue
        seen.add(pid)
        base = pathlib.Path('/proc') / str(pid)
        start_ticks = None
        try:
            fields = (base / 'stat').read_text().rsplit(')', 1)[1].split()
            state, start_ticks = fields[0], int(fields[19])
            if known is not None and pid in known and known[pid] != start_ticks:
                complete = False
                continue
            if state == 'Z':
                handled, row = classify_exit(pid, fields)
                if not handled: complete = False
                elif row is not None: processes.append(row)
                elif pid == root_pid: terminal = True
                continue
            values = {}
            for line in (base / 'status').read_text().splitlines():
                key, _, value = line.partition(':')
                if key in ('Uid', 'VmRSS'):
                    values[key] = value.split()
            uid = int(values['Uid'][1])
            rss = int(values['VmRSS'][0]) * 1024
            netns = (base / 'ns/net').stat().st_ino
            userns = (base / 'ns/user').stat().st_ino
            for task in (base / 'task').iterdir():
                try:
                    pending.extend(int(child) for child in (task / 'children').read_text().split())
                except (OSError, ValueError):
                    complete = False
            exe = (base / 'exe').stat()
            final_fields = (base / 'stat').read_text().rsplit(')', 1)[1].split()
            if final_fields[0] == 'Z':
                handled, row = classify_exit(pid, final_fields)
                if not handled: complete = False
                elif row is not None: processes.append(row)
                elif pid == root_pid: terminal = True
                continue
            if int(final_fields[19]) != start_ticks:
                complete = False
                continue
            observed[pid] = start_ticks
            processes.append({'pid': pid, 'uid': uid, 'rss_bytes': rss, 'netns_inode': netns, 'userns_inode': userns, 'exe_dev': exe.st_dev, 'exe_ino': exe.st_ino, 'start_ticks': start_ticks})
        except (FileNotFoundError, KeyError) as error:
            # A validated process can exit while its proc files are being read.
            # Do not reinterpret an unrelated missing status field as an exit.
            recoverable = isinstance(error, FileNotFoundError) or error.args == ('VmRSS',)
            if not recoverable or known is None or pid not in known or (start_ticks is not None and start_ticks != known[pid]):
                complete = False
                continue
            try:
                fields = (base / 'stat').read_text().rsplit(')', 1)[1].split()
                handled, row = classify_exit(pid, fields)
                if not handled: complete = False
                elif row is not None: processes.append(row)
                elif pid == root_pid: terminal = True
            except FileNotFoundError:
                if pid == root_pid: root_missing = True
                # A known child may have been reaped after discovery.
            except (OSError, ValueError, IndexError):
                complete = False
        except (OSError, ValueError, IndexError):
            complete = False
    if known is not None and not terminal and not root_missing:
        for pid, start_ticks in known.items():
            if pid in seen: continue
            try:
                fields = (pathlib.Path('/proc') / str(pid) / 'stat').read_text().rsplit(')', 1)[1].split()
                handled, row = classify_exit(pid, fields)
                if not handled: complete = False
                elif row is not None: processes.append(row)
            except FileNotFoundError:
                continue
            except (OSError, ValueError, IndexError):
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
    if known is not None and complete and not terminal and processes:
        identity = namespace_observation()
        if all(p['uid'] == identity['uid'] and p['userns_inode'] == identity['userns_inode'] and p['netns_inode'] == identity['netns_inode'] for p in processes):
            known.update(observed)
            if metadata is not None:
                metadata.update({p['pid']: dict(p) for p in processes if p['pid'] in observed})
    sample = {'started_ns': started_ns, 'monotonic_ns': time.monotonic_ns(), 'complete': complete, 'processes': processes, 'sockets': sockets}
    if known is not None:
        sample['terminal'] = terminal
        sample['root_missing'] = root_missing
    return sample


def _terminal_tree_gone(known, root_pid):
    for pid, start_ticks in known.items():
        if pid == root_pid: continue
        try:
            fields = (pathlib.Path('/proc') / str(pid) / 'stat').read_text().rsplit(')', 1)[1].split()
            if not _terminated_process(fields, start_ticks): return False
        except FileNotFoundError:
            continue
        except (OSError, ValueError, IndexError):
            return False
    return True



def _capture_terminal(sample, known, root_pid):
    return sample, _terminal_tree_gone(known, root_pid)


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


def collect_at49(binary, home, runtime, worker, pcm, private_dir, baseline):
    """Run the prescribed stalled first ASR followed by the real worker."""
    private = _private_directory(private_dir)
    runtime = _private_directory(runtime)
    if any(not pathlib.Path(p).is_absolute() for p in (binary, home, worker, pcm)) or any(runtime.iterdir()):
        raise ValueError('AT-49 requires absolute paths and an empty private runtime')
    validate_namespace_baseline(baseline, namespace_observation())
    source = pathlib.Path(__file__).parent / 'driver/src/bin/at49.rs'
    template = pathlib.Path(__file__).parent / 'at49_switch.py.in'
    hashes = {key: file_digest(path) for key, path in
              (('binary_sha256', binary), ('worker_sha256', worker), ('pcm_sha256', pcm),
               ('source_sha256', source), ('switch_template_sha256', template))}
    switch = runtime / 'switch'
    text = template.read_text().replace('@REAL_BINARY@', repr(str(worker)))
    fd = os.open(switch, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o700)
    with os.fdopen(fd, 'w') as stream:
        stream.write(text)
    packet_before = _packet_snapshot()
    with tempfile.TemporaryDirectory(dir=private) as temp:
        fd = os.open(pathlib.Path(temp) / 'at49.json', os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            process = subprocess.Popen([str(binary), str(home), str(runtime), str(switch), str(pcm), str(fd)],
                                       pass_fds=(fd,), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                       env={}, start_new_session=True)
            try:
                process.communicate(timeout=120)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.communicate()
                raise ValueError('AT-49 execution timed out')
            if process.returncode != 0 or os.fstat(fd).st_size > 10000:
                raise ValueError('AT-49 execution failed')
            os.lseek(fd, 0, os.SEEK_SET)
            with os.fdopen(os.dup(fd), 'r') as stream:
                result = json.load(stream)
        finally:
            os.close(fd)
    if any(file_digest(path) != hashes[key] for key, path in
           (('binary_sha256', binary), ('worker_sha256', worker), ('pcm_sha256', pcm),
            ('source_sha256', source), ('switch_template_sha256', template))):
        raise ValueError('AT-49 inputs changed')
    result.update(hashes, packet_before=packet_before, packet_after=_packet_snapshot(), namespace_baseline_digest=baseline['digest'], uid=os.geteuid(),
                  userns_inode=os.stat('/proc/self/ns/user').st_ino, netns_inode=os.stat('/proc/self/ns/net').st_ino, **host_identity())
    result['digest'] = record_digest(result)
    return result


def collect_offline_models(voldctl, home, artifacts, baseline, model_profile='cpu'):
    """Install and verify via the actual offline production CLI in a fresh home."""
    home = _private_directory(home)
    if any(home.iterdir()) or not pathlib.Path(voldctl).is_absolute() or not pathlib.Path(artifacts).is_absolute():
        raise ValueError('fresh private model home required')
    validate_namespace_baseline(baseline, namespace_observation())
    cli_hash = file_digest(voldctl)
    pins = selected_manifest(model_profile)
    if model_profile == 'cuda':
        check_embedded_manifest(voldctl, model_profile)
    before = _packet_snapshot()
    exits = []
    install = ['models', 'install'] + (['--cuda-qwen-1.5b'] if model_profile == 'cuda' else []) + ['--from-dir', str(artifacts)]
    for args in (install, ['models', 'verify']):
        result = subprocess.run([str(voldctl), *args], env={'HOME': str(home)},
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=600)
        exits.append(result.returncode)
        if result.returncode != 0:
            break
    after = _packet_snapshot()
    if file_digest(voldctl) != cli_hash:
        raise ValueError('model CLI changed')
    result = {'kind': 'offline_models', 'install_exit': exits[0], 'verify_exit': exits[1] if len(exits) == 2 else None,
              'binary_sha256': cli_hash, 'pins_sha256': hashlib.sha256(pins).hexdigest(), 'packet_before': before,
              'packet_after': after, 'uid': os.geteuid(), 'userns_inode': os.stat('/proc/self/ns/user').st_ino,
              'netns_inode': os.stat('/proc/self/ns/net').st_ino, 'namespace_baseline_digest': baseline['digest'], **host_identity()}
    if model_profile == 'cuda':
        result['model_profile'] = model_profile
        result['embedded_manifest_sha256'] = hashlib.sha256(pins).hexdigest()
    result['digest'] = record_digest(result)
    return result


def observe_cuda_generation(home, asr, manifest):
    """Read stable config/server identities; the managed runner verifies the generation."""
    rows = _manifest_rows(manifest)
    server, = [row for row in rows if row['name'] == 'llama-server']
    def read_identity(path, expected):
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
        try:
            before = os.fstat(fd)
            if not stat.S_ISREG(before.st_mode):
                raise ValueError('invalid generation artifact')
            with os.fdopen(os.dup(fd), 'rb') as stream:
                digest = hashlib.file_digest(stream, 'sha256').hexdigest()
            after = os.fstat(fd)
            path_stat = os.stat(path, follow_symlinks=False)
            identity = lambda s: (s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns)
            if identity(before) != identity(after) or identity(after) != identity(path_stat) or digest != expected:
                raise ValueError('generation artifact changed')
            return after
        finally:
            os.close(fd)
    manifest_sha256 = hashlib.sha256(manifest).hexdigest()
    home = pathlib.Path(home)
    read_identity(home / '.config/vold/models.toml', manifest_sha256)
    server_stat = read_identity(home / '.local/share/vold/models' / server['filename'], server['sha256'])
    asr_stat = os.stat(asr)
    if not stat.S_ISREG(asr_stat.st_mode):
        raise ValueError('invalid ASR executable')
    return {'model_profile': 'cuda', 'manifest_sha256': manifest_sha256, 'server_sha256': server['sha256'],
            'server_dev': server_stat.st_dev, 'server_ino': server_stat.st_ino,
            'asr_dev': asr_stat.st_dev, 'asr_ino': asr_stat.st_ino}


def collect_stream(binary, home, runtime, asr, profile, requests, private_dir, mode, baseline=None, *, runner='stream', dictionary=None, gpu_binary=None, gpu_uuid=None, model_profile='cpu'):
    """Run one persistent production stream; controlled fixtures are labelled separately."""
    if mode not in ('reference', 'controlled') or profile not in ('default', *PROFILES):
        raise ValueError('invalid collector mode')
    if runner not in ('stream', 'paced') or (runner == 'paced' and (dictionary is None or not pathlib.Path(dictionary).is_absolute())):
        raise ValueError('invalid runner')
    if model_profile not in ('cpu', 'cuda') or (model_profile == 'cuda' and runner != 'paced'):
        raise ValueError('invalid model profile')
    if (gpu_binary is None) != (gpu_uuid is None) or (gpu_binary is not None and (not pathlib.Path(gpu_binary).is_absolute() or not re.fullmatch(r'GPU-[0-9A-Fa-f-]+', gpu_uuid))):
        raise ValueError('invalid GPU monitor')
    private = _private_directory(private_dir)
    for path in (binary, home, runtime, asr):
        if not pathlib.Path(path).is_absolute():
            raise ValueError('absolute paths required')
    if mode == 'reference':
        validate_namespace_baseline(baseline, namespace_observation())
    if not isinstance(requests, list) or not requests or len(requests) > 5000:
        raise ValueError('invalid request count')
    requests = [dict(request) for request in requests]
    ids = []
    for request in requests:
        ident, path = request.get('id'), pathlib.Path(request.get('pcm_path', ''))
        if type(ident) is not int or ident < 0 or not path.is_absolute() or not path.is_file() or file_digest(path) != request.get('pcm_sha256'):
            raise ValueError('invalid or altered fixture')
        request['pcm_bytes'] = path.stat().st_size
        if request['pcm_bytes'] > 3_840_000 or request['pcm_bytes'] % 2:
            raise ValueError('invalid fixture length')
        ids.append(ident)
        if runner == 'paced' and (request.get('mode') not in ('dictation', 'command') or request.get('cohort') not in ('prime', 'warm', 'controlled_cold', 'actual_idle')):
            raise ValueError('invalid paced request')
    if ids != sorted(set(ids)):
        raise ValueError('request IDs must be unique and increasing')
    binary_hash, asr_hash = file_digest(binary), file_digest(asr)
    generation_before = observe_cuda_generation(home, asr, selected_manifest('cuda')) if model_profile == 'cuda' else None
    dictionary_hash = file_digest(dictionary) if runner == 'paced' else None
    gpu_hash = file_digest(gpu_binary) if gpu_binary is not None else None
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
            started_ns = time.monotonic_ns()
            samples, gpu_samples, monitor_errors, stop_sampling = [], [], [], threading.Event()
            known, metadata, exiting, terminal_samples = {}, {}, set(), []
            def sample():
                while not stop_sampling.is_set():
                    observation = _process_sample(process.pid, runtime, known, metadata, exiting)
                    if observation.pop('terminal') or observation.pop('root_missing'):
                        terminal_samples.append(_capture_terminal(observation, known, process.pid))
                        break
                    samples.append(observation)
                    if len(samples) >= 100_000:
                        break
                    stop_sampling.wait(0.05)
            monitor = threading.Thread(target=sample)
            monitor.start()
            def sample_device():
                while not stop_sampling.is_set():
                    try:
                        gpu_samples.append(sample_gpu(gpu_binary, gpu_uuid))
                    except (OSError, ValueError, subprocess.TimeoutExpired):
                        monitor_errors.append('gpu_monitor_failed'); break
                    if len(gpu_samples) >= 100_000:
                        monitor_errors.append('gpu_sample_limit'); break
                    stop_sampling.wait(1)
            gpu_monitor = threading.Thread(target=sample_device) if gpu_binary is not None else None
            if gpu_monitor: gpu_monitor.start()
            try:
                process.communicate(payload, timeout=max(30, len(requests) * 160 + sum(620 for item in requests if item.get('cohort') == 'actual_idle')))
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.communicate()
                raise ValueError('reference stream timed out')
            finally:
                finished_ns = time.monotonic_ns()
                stop_sampling.set()
                monitor.join()
                if gpu_monitor: gpu_monitor.join()
            if terminal_samples:
                terminal, descendants_gone_at_capture = terminal_samples[0]
                safe_sockets = all(entry['socket'] and entry['mode'] == 0o600 and entry['uid'] == os.geteuid() for entry in terminal['sockets'].values())
                if (process.returncode != 0 or not descendants_gone_at_capture or not terminal['complete'] or terminal['processes'] or not safe_sockets or
                    not _terminal_tree_gone(known, process.pid)):
                    terminal['complete'] = False
                    samples.append(terminal)
            if monitor_errors:
                raise ValueError('GPU monitoring incomplete')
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
    if runner == 'paced':
        if any(result.get('cohort') != request['cohort'] or result.get('mode') != request['mode'] for result, request in zip(results, requests)):
            raise ValueError('paced result mismatch')
        validate_paced_sequence(results, os.geteuid())
    if file_digest(binary) != binary_hash or file_digest(asr) != asr_hash or (runner == 'paced' and file_digest(dictionary) != dictionary_hash) or (gpu_binary is not None and file_digest(gpu_binary) != gpu_hash) or any(file_digest(item['pcm_path']) != item['pcm_sha256'] for item in requests):
        raise ValueError('reference inputs changed during collection')
    generation_after = observe_cuda_generation(home, asr, selected_manifest('cuda')) if model_profile == 'cuda' else None
    if generation_before != generation_after:
        raise ValueError('model generation changed during collection')
    return {'provenance': {'mode': mode, 'binary_sha256': binary_hash, 'asr_sha256': asr_hash,
                           'profile': profile, 'runner': runner, 'dictionary_sha256': dictionary_hash, 'gpu_monitor_sha256': gpu_hash, 'gpu_uuid': gpu_uuid, 'namespace_baseline_digest': baseline.get('digest') if baseline else None, 'netns_inode': os.stat('/proc/self/ns/net').st_ino,
                           'userns_inode': os.stat('/proc/self/ns/user').st_ino, 'uid': os.geteuid(), **host_identity()},
            'packet_before': packet_before, 'packet_after': packet_after,
            'sample_interval_ms': 50, 'started_ns': started_ns, 'finished_ns': finished_ns, 'process_samples': samples, 'gpu_samples': gpu_samples,
            'requests': requests, 'results': results,
            **({'generation_before': generation_before, 'generation_after': generation_after} if model_profile == 'cuda' else {})}


def run_driver(requests, *, with_identity=False):
    """Execute production cleanup APIs with private pipes and a 0600 result file."""
    root = pathlib.Path(__file__).resolve().parent
    if not isinstance(requests, list) or not requests or len(requests) > 1000:
        raise ValueError('invalid driver request batch')
    payload = ''.join(json.dumps(item, ensure_ascii=False) + '\n' for item in requests).encode()
    if len(payload) > 8_000_000:
        raise ValueError('driver input too large')
    build = subprocess.run(['cargo', 'build', '--quiet', '--offline', '--locked', '--bin', 'vold-m1-driver',
                            '--manifest-path', str(root / 'driver' / 'Cargo.toml'), '--message-format=json'],
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=120)
    if build.returncode != 0 or len(build.stdout) > 20_000_000:
        raise ValueError('production stage driver build failed')
    artifacts = [item.get('executable') for item in (json.loads(line) for line in build.stdout.splitlines())
                 if item.get('reason') == 'compiler-artifact' and item.get('target', {}).get('name') == 'vold-m1-driver' and item.get('executable')]
    if len(artifacts) != 1 or not pathlib.Path(artifacts[0]).is_absolute():
        raise ValueError('missing production stage driver')
    binary = pathlib.Path(artifacts[0]); binary_sha256 = file_digest(binary)
    with tempfile.TemporaryDirectory(dir=root) as temp:
        result_path = pathlib.Path(temp) / 'result.ndjson'
        fd = os.open(result_path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            command = [str(binary), str(fd)]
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
    if file_digest(binary) != binary_sha256:
        raise ValueError('stage driver changed')
    return (results, binary_sha256) if with_identity else results


def collect_idle_memory(binary, home, runtime, asr, llama, pcm, profile, private_dir, baseline, build):
    """Hold a real reference stream across an actual idle interval; never retrigger."""
    for path in (binary, home, runtime, asr, llama, pcm):
        if not pathlib.Path(path).is_absolute(): raise ValueError('absolute paths required')
    validate_namespace_baseline(baseline, namespace_observation())
    if profile not in ('default', *PROFILES): raise ValueError('invalid profile')
    identities = {'binary_sha256': file_digest(binary), 'asr_sha256': file_digest(asr),
                  'llama_sha256': file_digest(llama)}
    if (identities['binary_sha256'] != build['executables']['stream'] or identities['asr_sha256'] != build['executables']['asr'] or
        identities['llama_sha256'] != build['artifacts']['llama-server']):
        raise ValueError('idle executable pins mismatch')
    pcm_hash = file_digest(pcm)
    llama_stat, asr_stat, root_stat = (os.stat(path) for path in (llama, asr, binary))
    packet_before = _packet_snapshot()
    private = _private_directory(private_dir)
    with tempfile.TemporaryDirectory(dir=private) as temp:
        fd = os.open(pathlib.Path(temp) / 'result.ndjson', os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
        process = None
        try:
            process = subprocess.Popen([str(binary), '--reference-stream', str(home), str(runtime), str(asr), str(fd), profile],
                                       stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                       pass_fds=(fd,), env={}, start_new_session=True)
            process.stdin.write((json.dumps({'id': 1, 'pcm_path': str(pcm)}) + '\n').encode())
            process.stdin.flush()
            deadline = time.monotonic() + 180
            frame = b''
            while time.monotonic() < deadline:
                if process.poll() is not None: raise ValueError('stream exited before prime')
                frame = os.pread(fd, 1_000_001, 0)
                if b'\n' in frame: break
                time.sleep(0.05)
            if len(frame) > 1_000_000 or frame.count(b'\n') != 1 or not frame.endswith(b'\n'):
                raise ValueError('prime result missing or invalid')
            result = json.loads(frame)
            completed_ns = time.monotonic_ns()
            if result.get('utterance_id') != 1 or result.get('status') != 'delivered' or result.get('fallback_chunks') != 0 or result.get('fallback_reason') is not None:
                raise ValueError('prime failed')
            before = _process_sample(process.pid, runtime)
            def identity(sample, st, pid=None):
                matches = [p for p in sample['processes'] if (p['exe_dev'], p['exe_ino']) == (st.st_dev, st.st_ino) and (pid is None or p['pid'] == pid)]
                if len(matches) != 1: raise ValueError('idle process not uniquely identified')
                return {k: matches[0][k] for k in ('pid', 'start_ticks', 'exe_dev', 'exe_ino')}
            roles = {'root': identity(before, root_stat, process.pid), 'asr': identity(before, asr_stat), 'llama': identity(before, llama_stat)}
            deadline_ns = before['monotonic_ns'] + 600_000_000_000
            while time.monotonic_ns() < deadline_ns:
                if process.poll() is not None: raise ValueError('stream exited during idle')
                time.sleep(max(0, min(1, (deadline_ns - time.monotonic_ns()) / 1_000_000_000)))
            # Permit the periodic idle tick and worker shutdown to complete.
            until = time.monotonic() + 15
            while True:
                if process.poll() is not None: raise ValueError('stream exited during idle')
                after = _process_sample(process.pid, runtime)
                if 'llm.sock' not in after['sockets'] and not (pathlib.Path('/proc') / str(roles['llama']['pid'])).exists(): break
                if time.monotonic() >= until: raise ValueError('idle unload not observed')
                time.sleep(0.1)
            if os.pread(fd, 1_000_001, 0) != frame: raise ValueError('unexpected retrigger result')
            packet_after = _packet_snapshot()
            observation = {'kind':'stream_idle_memory', 'mode':'reference', **identities, **namespace_observation(), **host_identity(),
                           'namespace_baseline_digest':baseline['digest'], 'llama_dev':llama_stat.st_dev, 'llama_ino':llama_stat.st_ino,
                           'packet_before':packet_before, 'packet_after':packet_after, 'roles':roles, 'before':before, 'after':after, 'llama_pid_gone':True,
                           'prime':{'status':result['status'], 'fallback_chunks':result['fallback_chunks'], 'fallback_reason':result['fallback_reason'],
                                    'completed_ns':completed_ns, 'pcm_sha256':pcm_hash}}
            observation['digest'] = record_digest(observation)
            validate_idle_memory(observation, baseline, build)
            if any(file_digest(path) != expected for path, expected in ((binary, identities['binary_sha256']), (asr, identities['asr_sha256']), (llama, identities['llama_sha256']), (pcm, pcm_hash))):
                raise ValueError('idle inputs changed')
        finally:
            if process is not None:
                if process.stdin: process.stdin.close()
                try: process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL); process.wait()
            os.close(fd)
    if process.returncode != 0: raise ValueError('idle stream shutdown failed')
    return observation


# These words are protected by the deterministic cleaner alongside numbers,
# contractions, and any whitespace token containing a hyphen or underscore.
_RULE_PROTECTED = set(('no not never none zero one two three four five six seven eight nine ten '
    'eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty thirty forty '
    'fifty sixty seventy eighty ninety hundred thousand million billion trillion first second third '
    'fourth fifth sixth seventh eighth ninth tenth eleventh twelfth thirteenth fourteenth fifteenth '
    'sixteenth seventeenth eighteenth nineteenth twentieth thirtieth fortieth fiftieth sixtieth '
    'seventieth eightieth ninetieth hundredth thousandth millionth billionth trillionth neither nor '
    'nothing nobody nowhere cannot without').split())
_RULE_FILLERS = set('um uh er ah mm hmm'.split())
_RULE_REPEATS = set('the a an i to and of in it is that we you'.split())
# Unicode White_Space, matching Rust's char::is_whitespace (not Python's extra C0 controls).
_RULE_WHITESPACE = re.compile(r'[\u0009-\u000d\u0020\u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+')
_RULE_ASCII = str.maketrans({**dict.fromkeys('‘’‚‛', "'"), **dict.fromkeys('“”„‟', '"'),
                            **dict.fromkeys('–—−', '-'), '…': '...'})


def _rule_normalize(text):
    text = ''.join(char.lower() for char in unicodedata.normalize('NFKC', text))
    start, end = 0, len(text)
    while start < end and not text[start].isalnum(): start += 1
    while end > start and not text[end - 1].isalnum(): end -= 1
    return text[start:end]


def _rule_protected(word):
    normalized = _rule_normalize(word)
    return (any(char in '-_' or unicodedata.category(char).startswith('N') for char in word) or
            normalized.endswith(("n't", "n’t")) or normalized in _RULE_PROTECTED)


def _rule_core_bounds(word):
    positions = [i for i, char in enumerate(word)
                 if char.isalnum() or unicodedata.category(char).startswith('M')]
    return (positions[0], positions[-1] + 1) if positions else None


def rule_expected(input_text, profile):
    """Derive empty-dictionary output solely from the actual input and profile."""
    if not isinstance(input_text, str) or profile not in ('default', 'code', 'prompt', 'document'):
        raise ValueError('invalid rule-cleaner input or profile')
    pending = [word for word in _RULE_WHITESPACE.split(input_text) if word]
    cleaned = []
    previous = ''
    previous_protected = False
    index = 0
    while index < len(pending):
        word = pending[index]
        index += 1
        bounds = _rule_core_bounds(word)
        token = _rule_normalize(word[bounds[0]:bounds[1]]) if bounds else ''
        protected = _rule_protected(word)
        if not protected and token in _RULE_FILLERS:
            prefix, suffix = word[:bounds[0]], word[bounds[1]:]
            if suffix.startswith(','):
                suffix = suffix[1:]
            elif prefix.endswith(','):
                prefix = prefix[:-1]
            elif cleaned and not _rule_protected(cleaned[-1]) and cleaned[-1].endswith(','):
                cleaned[-1] = cleaned[-1][:-1]
                if not cleaned[-1]: cleaned.pop()
            elif index < len(pending) and pending[index] == ',':
                index += 1
            punctuation = prefix + suffix
            if punctuation:
                if cleaned and not _rule_protected(cleaned[-1]): cleaned[-1] += punctuation
                else: cleaned.append(punctuation)
            continue
        if not protected and token in _RULE_REPEATS and token == previous and not previous_protected:
            if bounds and cleaned: cleaned[-1] += word[:bounds[0]] + word[bounds[1]:]
            continue
        previous, previous_protected = token, protected
        cleaned.append(word)

    if profile in ('code', 'prompt'):
        cleaned = [word if _rule_protected(word) else word.translate(_RULE_ASCII) for word in cleaned]
    text = ' '.join(cleaned)
    if profile == 'document':
        # Protected tokens are opaque to document phrase recognition.
        protected_chars = set()
        offset = 0
        for word in cleaned:
            if _rule_protected(word): protected_chars.update(range(offset, offset + len(word)))
            offset += len(word) + 1
        def identifier(char):
            return char.isalnum() or char == '_' or unicodedata.category(char).startswith('M')
        out = []
        pos = 0
        while pos < len(text):
            found = None
            if pos == 0 or not identifier(text[pos - 1]):
                for phrase, replacement in (('new paragraph', '\n\n'), ('new line', '\n')):
                    end = pos + len(phrase)
                    if (text[pos:end].lower() == phrase and
                        (end == len(text) or not identifier(text[end])) and
                        not any(i in protected_chars for i in range(pos, end))):
                        found = (end, replacement)
                        break
            if found:
                if out and out[-1] == ' ': out.pop()
                out.append(found[1])
                pos = found[0]
                if pos < len(text) and text[pos] == ' ': pos += 1
            else:
                out.append(text[pos]); pos += 1
        text = ''.join(out)
    return text + (' ' if profile in ('default', 'document') else '')


def rule_safety(input_text, output, profile='default'):
    if not isinstance(input_text, str) or not isinstance(output, str):
        return False
    try:
        return output == rule_expected(input_text, profile)
    except ValueError:
        return False


def verify_rule_runs(corpus, runs):
    validate_corpus(corpus)
    if not isinstance(runs, list) or len(runs) != len(corpus['clips']):
        raise ValueError('incomplete disabled cleanup suite')
    by_id = {item.get('case_id'): item for item in runs if isinstance(item, dict)}
    if len(by_id) != len(runs) or set(by_id) != {case['id'] for case in corpus['clips']}:
        raise ValueError('invalid disabled cleanup coverage')
    profiles = {case['id']: case['profile'] for case in corpus['clips']}
    for run in runs:
        if (run.get('asr_adapter') != 'injected' or run.get('fallback_chunks') != 0 or
            run.get('requests') != 0 or run.get('first') != run.get('second') or
            not rule_safety(run.get('input'), run.get('first'), profiles[run['case_id']])):
            return False
    return True


def collect_rule_runs(corpus, golden_runs, private_dir, *, with_identity=False):
    """Run disabled StagePipeline twice per actual ASR input with a socket trap."""
    validate_corpus(corpus)
    _private_directory(private_dir)
    if not isinstance(golden_runs, list) or len(golden_runs) != len(corpus['clips']):
        raise ValueError('missing actual ASR inputs')
    by_id = {item.get('case_id'): item for item in golden_runs if isinstance(item, dict)}
    if len(by_id) != len(golden_runs) or set(by_id) != {case['id'] for case in corpus['clips']}:
        raise ValueError('invalid actual ASR inputs')
    with tempfile.TemporaryDirectory(prefix='vold-m1-rule-') as temp:
        runtime = pathlib.Path(temp)
        path = runtime / 'trap.sock'
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as trap:
            trap.bind(str(path)); trap.listen(512); trap.setblocking(False)
            requests = []
            for index, case in enumerate(corpus['clips']):
                raw = by_id[case['id']].get('raw_asr')
                if not isinstance(raw, str) or not raw:
                    raise ValueError('missing actual ASR input')
                for repeat in range(2):
                    requests.append({'id': index * 2 + repeat + 1, 'mode': 'stage_disabled',
                                     'profile': case['profile'], 'runtime': str(runtime), 'socket': str(path),
                                     'duration_ms': 1000, 'text': raw})
            results, driver_sha256 = run_driver(requests, with_identity=True)
            connections = 0
            while True:
                try:
                    conn, _ = trap.accept()
                except BlockingIOError:
                    break
                conn.close(); connections += 1
        rows = []
        for index, case in enumerate(corpus['clips']):
            first, second = results[index * 2:index * 2 + 2]
            rows.append({'case_id': case['id'], 'input': by_id[case['id']]['raw_asr'],
                         'first': first['text'], 'second': second['text'],
                         'fallback_chunks': max(first['fallback_chunks'], second['fallback_chunks']),
                         'asr_adapter': first['asr_adapter'] if first['asr_adapter'] == second['asr_adapter'] else None,
                         'requests': connections})
        return (rows, driver_sha256) if with_identity else rows


def collect_fault_runs(*, with_identity=False):
    """Exercise both specified fault cases through the public StagePipeline."""
    with tempfile.TemporaryDirectory(prefix='vold-m1-fault-') as temp:
        root = pathlib.Path(temp); path = root / 'llm.sock'
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as server:
            server.bind(str(path)); os.chmod(path, 0o600); server.listen(16); server.setblocking(False)
            text = AT34_TRANSCRIPT
            base = {'profile': 'default', 'text': text, 'duration_ms': 70000,
                    'runtime': str(root), 'socket': str(path)}
            unavailable_results, driver_sha256 = run_driver([{**base, 'id': 33, 'mode': 'stage_disabled'},
                                                              {**base, 'id': 34, 'mode': 'stage_unavailable'}], with_identity=True)
            rule, unavailable = unavailable_results
            try:
                peer, _ = server.accept()
            except BlockingIOError:
                count = 0
            else:
                peer.close(); count = 1
        path.unlink()
        calls, errors = [], []
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as server:
            server.bind(str(path)); os.chmod(path, 0o600); server.listen(8); server.settimeout(10)
            def serve():
                try:
                    while True:
                        peer, _ = server.accept()
                        with peer:
                            data = b''
                            while b'\r\n\r\n' not in data:
                                chunk = peer.recv(4096)
                                if not chunk or len(data) > 1_000_000: raise ValueError('invalid request')
                                data += chunk
                            head, body = data.split(b'\r\n\r\n', 1)
                            length = next(int(line.split(b':', 1)[1]) for line in head.split(b'\r\n') if line.lower().startswith(b'content-length:'))
                            if length > 1_000_000: raise ValueError('oversized request')
                            while len(body) < length:
                                chunk = peer.recv(4096)
                                if not chunk: raise ValueError('short request')
                                body += chunk
                            route = head.split(b' ')[1].decode('ascii'); calls.append(route)
                            if route == '/tokenize': answer = {'tokens': [1, 2, 3]}
                            elif route == '/apply-template': answer = {'prompt': 'rendered'}
                            elif route == '/v1/chat/completions': answer = {'choices': [{'message': {'content': 'REJECTED_CANARY'}, 'finish_reason': 'length'}]}
                            else: raise ValueError('unexpected route')
                            payload = json.dumps(answer).encode()
                            peer.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ' + str(len(payload)).encode() + b'\r\nConnection: close\r\n\r\n' + payload)
                            if route == '/v1/chat/completions': break
                except (OSError, ValueError, StopIteration) as error:
                    errors.append(type(error).__name__)
            thread = threading.Thread(target=serve); thread.start()
            try:
                prompt = {'profile': 'prompt', 'text': 'um, safe text', 'duration_ms': 2000,
                          'runtime': str(root), 'socket': str(path)}
                results, second_hash = run_driver([{**prompt, 'id': 42, 'mode': 'stage_disabled'},
                                                   {**prompt, 'id': 43, 'mode': 'stage_ready'}], with_identity=True)
                expected, actual = results
            finally:
                thread.join(timeout=11)
            if thread.is_alive() or errors:
                raise ValueError('controlled server incomplete: ' + ','.join(errors) + ' / ' + str(calls) + ' / ' + str(actual.get('fallback_reason')))
            if second_hash != driver_sha256:
                raise ValueError('stage driver changed between checks')
    evidence = {'at34c': {'input': text, 'output': unavailable['text'], 'rule_output': rule['text'], 'profile': 'default', 'requests': count,
                      'rule_fallback_chunks': rule['fallback_chunks'], 'rule_total_chunks': rule['total_chunks'], 'rule_asr_adapter': rule['asr_adapter'],
                      'fallback_reason': unavailable['fallback_reason'], 'fallback_chunks': unavailable['fallback_chunks'],
                      'total_chunks': unavailable['total_chunks'], 'duration_ms': 70000, 'asr_adapter': unavailable['asr_adapter']},
            'at43a': {'output': actual['text'], 'rule_output': expected['text'],
                      'fallback_reason': actual['fallback_reason'], 'fallback_chunks': actual['fallback_chunks'],
                      'total_chunks': actual['total_chunks'], 'completion_requests': calls.count('/v1/chat/completions'),
                      'asr_adapter': actual['asr_adapter']}}
    return (evidence, driver_sha256) if with_identity else evidence


def golden_accuracy_pass(totals, failures):
    return (all(failures[x] == 0 for x in ('negation', 'number', 'identifier')) and
            failures['literal_like'] * 100 <= totals['literal_like'] * 5 and
            failures['self_correction'] * 100 <= totals['self_correction'] * 10 and
            all(failures[p] * 100 <= totals[p] * 10 for p in PROFILES))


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
    accuracy_pass = golden_accuracy_pass(totals, failures)
    return {'accuracy_pass': bool(accuracy_pass), 'totals': dict(totals), 'failures': dict(failures),
            'raw_wer_edits': edits, 'raw_wer_words': word_count, 'raw_wer_missing': missing_raw,
            'completed': completed, 'eligible': eligible,
            'completion_pass': eligible > 0 and completed * 10 >= eligible * 9}


def qualifying_prior_accuracy_failure(original, current, runs):
    """Count only delivered, nonfallback errors on exactly unchanged fixtures."""
    try:
        validate_corpus(original)
        original_cases = {case['id']: case for case in original['clips']}
        current_cases = {case['id']: case for case in current['clips']}
        if len(current_cases) != len(current['clips']) or not isinstance(runs, list):
            return False
        observed = {row['case_id']: row for row in runs}
        if len(observed) != len(runs) or set(observed) != set(original_cases):
            return False
        totals = collections.Counter()
        failures = collections.Counter()
        for ident, case in original_cases.items():
            label = case['profile'] if case['category'] == 'profile' else case['category']
            totals[label] += 1
            row = observed[ident]
            if (current_cases.get(ident) == case and row.get('status') == 'delivered' and
                row.get('fallback_chunks') == 0 and row.get('fallback_reason') is None and
                isinstance(row.get('raw_asr'), str) and bool(row['raw_asr'].strip()) and
                isinstance(row.get('text'), str) and bool(row['text'].strip()) and
                not golden_case(case, row['text'], row['raw_asr'])):
                failures[label] += 1
        return not golden_accuracy_pass(totals, failures)
    except (KeyError, TypeError, ValueError, AttributeError):
        return False


def validate_warm_observation(warm, uid):
    if not isinstance(warm, dict) or type(warm.get('prime_id')) is not int or warm['prime_id'] < 0 or warm.get('cold_notice') is not False or type(uid) is not int:
        raise ValueError('warm start not observed')
    sockets = warm.get('sockets')
    if not isinstance(sockets, dict):
        raise ValueError('warm sockets not observed')
    for name in ('asr', 'llm'):
        entry = sockets.get(name)
        if not isinstance(entry, dict) or entry.get('socket') is not True or entry.get('mode') != 0o600 or entry.get('uid') != uid or type(entry.get('dev')) is not int or type(entry.get('ino')) is not int or entry['ino'] <= 0:
            raise ValueError('warm socket identity invalid')
    workers = warm.get('workers')
    if not isinstance(workers, dict): raise ValueError('warm worker identity missing')
    for name in ('asr', 'llm'):
        worker = workers.get(name)
        if not isinstance(worker, dict) or any(type(worker.get(key)) is not int or worker[key] <= 0 for key in ('pid', 'start_ticks', 'exe_dev', 'exe_ino')):
            raise ValueError('warm worker identity invalid')
    if workers['asr']['pid'] == workers['llm']['pid']:
        raise ValueError('worker identities overlap')
    return True


def validate_endpoint(result):
    endpoint = result.get('stop_to_stage2_done_us')
    if result.get('status') != 'delivered':
        if endpoint is not None: raise ValueError('failed result has a completion endpoint')
        return
    if type(endpoint) is not int or endpoint <= 0:
        raise ValueError('missing successful stage endpoint')
    start, end = result.get('stop_monotonic_ns'), result.get('terminal_monotonic_ns')
    if start is not None or end is not None:
        if type(start) is not int or type(end) is not int or start >= end or endpoint * 1000 > end - start:
            raise ValueError('stage endpoint outside stop-to-terminal interval')
    else:
        elapsed = result.get('stop_to_terminal_ms')
        if type(elapsed) is not int or elapsed < 0 or endpoint >= (elapsed + 1) * 1000:
            raise ValueError('missing monotonic terminal interval')


def validate_paced_sequence(results, uid):
    prime = None
    previous = None
    previous_terminal = None
    for result in results:
        trigger, terminal = result.get('pretrigger_monotonic_ns'), result.get('terminal_monotonic_ns')
        if type(trigger) is int and previous_terminal is not None and trigger < previous_terminal:
            raise ValueError('overlapping paced observations')
        if type(terminal) is int:
            if (type(trigger) is int and terminal < trigger) or (previous_terminal is not None and terminal < previous_terminal):
                raise ValueError('overlapping paced observations')
            previous_terminal = terminal
        cohort = result.get('cohort')
        if cohort == 'prime':
            prime = None
            if result.get('status') == 'delivered' and result.get('fallback_reason') is None:
                observed = {'prime_id':result.get('utterance_id'), 'cold_notice':False,
                            'sockets':result.get('terminal_sockets'), 'workers':result.get('terminal_workers')}
                try:
                    validate_warm_observation(observed, uid)
                    prime = observed
                except ValueError:
                    pass
        elif cohort in ('controlled_cold', 'actual_idle'):
            prime = None
            if result.get('unload_confirmed') is True:
                validate_cold_observation(result, previous, uid)
        elif cohort == 'warm':
            if result.get('capture_observed') is False:
                prime = None
                continue
            observation = result.get('warm_observation')
            validate_warm_observation(observation, uid)
            if prime is None or any(observation[key] != prime[key] for key in ('prime_id', 'sockets', 'workers')):
                raise ValueError('missing same-session prime')
        else:
            raise ValueError('invalid paced cohort')
        previous = result
    return True


def validate_cold_observation(result, previous, uid):
    """Infer acknowledged unload only from the retained verified worker and policy path."""
    obs = result.get('unload_observation')
    if not isinstance(obs, dict) or not isinstance(previous, dict) or obs.get('kind') != result.get('cohort'):
        raise ValueError('cold observation missing')
    prior = {key: previous.get(key) for key in ('utterance_id', 'status', 'fallback_reason', 'terminal_sockets', 'terminal_workers')}
    if obs.get('prior') != prior or prior['status'] != 'delivered' or prior['fallback_reason'] is not None:
        raise ValueError('cold observation lacks previous ready workers')
    before, after = obs.get('before'), obs.get('after')
    if not isinstance(before, dict) or not isinstance(after, dict) or before.get('sockets') != prior['terminal_sockets'] or before.get('workers') != prior['terminal_workers']:
        raise ValueError('cold worker changed before unload')
    validate_warm_observation({'prime_id':prior['utterance_id'], 'cold_notice':False,
                               'sockets':before['sockets'], 'workers':before['workers']}, uid)
    if (not isinstance(after.get('sockets'), dict) or not isinstance(after.get('workers'), dict) or
        after['sockets'].get('asr') != before['sockets']['asr'] or after['workers'].get('asr') != before['workers']['asr'] or
        after['sockets'].get('llm') is not None or after['workers'].get('llm') is not None or
        obs.get('cold_notice') is not True):
        raise ValueError('cold worker transition not observed')
    previous_end, before_ns, trigger = previous.get('terminal_monotonic_ns'), obs.get('before_monotonic_ns'), result.get('pretrigger_monotonic_ns')
    if any(type(v) is not int for v in (previous_end, before_ns, trigger)) or not previous_end <= before_ns <= trigger or before_ns - previous_end >= 600_000_000_000:
        raise ValueError('cold transition clock invalid')
    elapsed = obs.get('elapsed_before_ms')
    if type(elapsed) is not int or elapsed < 0 or abs(elapsed - (before_ns - previous_end) // 1_000_000) > 100:
        raise ValueError('cold precondition elapsed mismatch')
    if result['cohort'] == 'controlled_cold':
        if obs.get('explicit_returned') is not True or result.get('unload_api_called') is not True:
            raise ValueError('explicit unload did not return')
    elif (type(obs.get('idle_elapsed_ms')) is not int or obs['idle_elapsed_ms'] < 600_000 or
          obs['idle_elapsed_ms'] != result.get('idle_elapsed_ms') or trigger - previous_end < 600_000_000_000):
        raise ValueError('idle interval did not elapse')
    return True


def benchmark(records, replay_pins=None):
    if not isinstance(records, list):
        raise ValueError('missing benchmark observations')
    groups = collections.defaultdict(list)
    missing = collections.Counter()
    eligible_counts = collections.Counter()
    cleanup_completed = collections.Counter()
    complete_long = collections.Counter()
    missing_long = collections.Counter()
    long_chunks = collections.defaultdict(list)
    seen = set()
    for run in records:
        if not isinstance(run, dict) or not isinstance(run.get('id'), str) or not run['id'] or run['id'] in seen:
            raise ValueError('duplicate benchmark identifier')
        seen.add(run['id'])
        band, cohort = run.get('band'), run.get('cohort')
        if band not in ('short', 'medium', 'long', 'command') or cohort not in ('warm', 'controlled_cold', 'actual_idle'):
            raise ValueError('invalid benchmark cohort')
        if run.get('capture_observed') is False:
            if run.get('status') == 'delivered' or run.get('post_vad_ms') != 0: raise ValueError('invalid uncaptured result')
            continue
        if cohort == 'warm':
            validate_warm_observation(run.get('warm_observation'), run.get('uid'))
        duration, endpoint = run.get('post_vad_ms'), run.get('stop_to_stage2_done_us')
        if run.get('status') == 'cancelled':
            continue
        if type(duration) is not int or duration < 0:
            raise ValueError('missing benchmark eligibility')
        if duration == 0:
            _, eligible = completion([run], replay_pins)
            if eligible != 1:
                continue
            duration = run['eligibility_replay']['samples'] * 1000 // 16000
        if duration < 150:
            continue
        status = run.get('status')
        if not isinstance(status, str) or not status:
            raise ValueError('missing benchmark terminal status')
        validate_endpoint(run)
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
                long_chunks[(cohort, band)].extend(durations)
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
            chunk_samples = sorted(long_chunks[(cohort, band)])
            item['chunk_samples_us'] = chunk_samples
            if len(chunk_samples) >= 50:
                item['chunk_p50_us'] = chunk_samples[math.ceil(0.50 * len(chunk_samples)) - 1]
                item['chunk_p95_us'] = chunk_samples[math.ceil(0.95 * len(chunk_samples)) - 1]
        if len(points) >= 50:
            item['p50_us'], item['p95_us'] = rank(0.50), rank(0.95)
        result[cohort][band] = item
    return result


def _source_in_scope(name):
    parts = pathlib.PurePosixPath(name).parts
    if any(part in ('target', '__pycache__') or part.startswith('tmp') for part in parts):
        return False
    return name in ('Cargo.toml', 'Cargo.lock', 'models/reference-models.toml', 'models/qwen-cuda-overlay.toml') or any(
        name.startswith(prefix + '/') for prefix in ('crates', 'acceptance/m1', 'acceptance/fixtures/golden'))


def source_identity(revision=None):
    root = pathlib.Path(__file__).resolve().parents[2]
    if revision is None:
        files = [root / 'Cargo.toml', root / 'Cargo.lock', root / 'models/reference-models.toml']
        overlay = root / 'models/qwen-cuda-overlay.toml'
        if overlay.exists():
            files.append(overlay)
        for directory in ('crates', 'acceptance/m1', 'acceptance/fixtures/golden'):
            files.extend(path for path in (root / directory).rglob('*')
                         if path.is_file() and _source_in_scope(path.relative_to(root).as_posix()))
        manifest = {path.relative_to(root).as_posix(): file_digest(path) for path in sorted(set(files))}
    else:
        listing = subprocess.check_output(['git', 'ls-tree', '-rz', '--full-tree', revision], cwd=root, timeout=30)
        entries = []
        for entry in listing.split(b'\0'):
            if not entry:
                continue
            meta, raw_name = entry.split(b'\t', 1)
            mode, kind, oid = meta.split(b' ')
            name = raw_name.decode('utf-8')
            if _source_in_scope(name):
                if kind != b'blob' or mode not in (b'100644', b'100755'):
                    raise ValueError('unsupported source tree entry')
                entries.append((name, oid))
        data = subprocess.check_output(['git', 'cat-file', '--batch'], cwd=root,
                                       input=b''.join(oid + b'\n' for _, oid in entries), timeout=30)
        manifest = {}
        offset = 0
        for name, oid in entries:
            end = data.index(b'\n', offset)
            actual, kind, size = data[offset:end].split(b' ')
            if actual != oid or kind != b'blob':
                raise ValueError('invalid source tree blob')
            start = end + 1
            end = start + int(size)
            manifest[name] = hashlib.sha256(data[start:end]).hexdigest()
            if data[end:end + 1] != b'\n':
                raise ValueError('invalid source tree blob framing')
            offset = end + 1
    return record_digest(manifest)


def _digest_checked(value):
    if not isinstance(value, dict) or value.get('digest') != record_digest({key: item for key, item in value.items() if key != 'digest'}):
        raise ValueError('missing or altered observation')


def _unchanged_packet_counters(before, after):
    if not isinstance(before, dict) or not before or before != after:
        return False
    return all(isinstance(name, str) and name and isinstance(value, dict) and
               all(type(value.get(key)) is int and value[key] >= 0 for key in ('rx_packets', 'tx_packets'))
               for name, value in before.items())


def validate_unique_collections(items):
    digests, observations, paced_observations = set(), set(), set()
    for item in items:
        _digest_checked(item)
        digest = item['digest']
        if digest in digests:
            raise ValueError('duplicate collection digest')
        digests.add(digest)
        provenance = item['provenance']
        for request in item['requests']:
            identity = (provenance['boot_id'], item['started_ns'], item['finished_ns'], request['id'])
            if identity in observations:
                raise ValueError('duplicate underlying observation')
            observations.add(identity)
        if provenance.get('runner') == 'paced':
            for result in item['results']:
                stamp = (result.get('pretrigger_monotonic_ns'), result.get('stop_monotonic_ns'), result.get('terminal_monotonic_ns'))
                if type(stamp[0]) is int and type(stamp[2]) is int:
                    identity = (provenance['boot_id'], *stamp)
                    if identity in paced_observations:
                        raise ValueError('duplicate paced observation')
                    paced_observations.add(identity)


def _reference_collection(collection, baseline, build):
    _digest_checked(collection)
    provenance = collection.get('provenance')
    if not isinstance(provenance, dict) or provenance.get('mode') != 'reference':
        raise ValueError('controlled collection is not reference evidence')
    validate_namespace_baseline(baseline, provenance)
    if provenance.get('namespace_baseline_digest') != baseline['digest']:
        raise ValueError('namespace baseline mismatch')
    if provenance.get('cpu_model') != build['hardware']['cpu_model'] or provenance.get('boot_id') != build['hardware']['boot_id']:
        raise ValueError('reference machine identity changed')
    runner = provenance.get('runner')
    if runner not in ('stream', 'paced') or provenance.get('binary_sha256') != build['executables'][runner] or provenance.get('asr_sha256') != build['executables']['asr']:
        raise ValueError('worker identity mismatch')
    if not _unchanged_packet_counters(collection.get('packet_before'), collection.get('packet_after')):
        raise ValueError('packet evidence missing or nonzero')
    samples = collection.get('process_samples')
    if not isinstance(samples, list) or len(samples) < 2 or collection.get('sample_interval_ms') != 50:
        raise ValueError('process observations missing')
    seen_sockets = set()
    previous = None
    for sample in samples:
        stamp = sample.get('monotonic_ns')
        if sample.get('complete') is not True or type(stamp) is not int or (previous is not None and not 0 < stamp - previous <= 250_000_000):
            raise ValueError('incomplete process sampling')
        previous = stamp
        processes = sample.get('processes')
        if not isinstance(processes, list) or not processes:
            raise ValueError('missing process tree')
        for process in processes:
            if (process.get('uid') != provenance['uid'] or process.get('userns_inode') != provenance['userns_inode'] or
                process.get('netns_inode') != provenance['netns_inode'] or type(process.get('rss_bytes')) is not int or process['rss_bytes'] < 0 or
                type(process.get('pid')) is not int or process['pid'] <= 0):
                raise ValueError('invalid process identity or memory')
        for name, entry in sample.get('sockets', {}).items():
            if name not in ('asr.sock', 'llm.sock') or entry.get('socket') is not True or entry.get('mode') != 0o600 or entry.get('uid') != provenance['uid'] or type(entry.get('ino')) is not int or entry['ino'] <= 0:
                raise ValueError('unsafe worker socket')
            seen_sockets.add(name)
    if seen_sockets != {'asr.sock', 'llm.sock'}:
        raise ValueError('worker socket observation missing')
    start, end = collection.get('started_ns'), collection.get('finished_ns')
    if (type(start) is not int or type(end) is not int or end < start or
        not 0 <= samples[0]['monotonic_ns'] - start <= 250_000_000 or
        not 0 <= end - samples[-1]['monotonic_ns'] <= 250_000_000):
        raise ValueError('process lifetime not sampled')
    requests, results = collection.get('requests'), collection.get('results')
    if not isinstance(requests, list) or not isinstance(results, list) or not requests or len(requests) != len(results):
        raise ValueError('incomplete collection results')
    ids = [item.get('id') for item in requests]
    if any(type(x) is not int or x < 0 for x in ids) or ids != sorted(set(ids)) or [item.get('utterance_id') for item in results] != ids:
        raise ValueError('collection correlation failed')
    for request, result in zip(requests, results):
        if (not isinstance(request.get('pcm_sha256'), str) or not HEX.fullmatch(request['pcm_sha256']) or
            type(request.get('pcm_bytes')) is not int or not 0 <= request['pcm_bytes'] <= 3_840_000 or request['pcm_bytes'] % 2 or
            (runner == 'paced' and (result.get('requested_samples') != request['pcm_bytes'] // 2 or
             type(result.get('post_vad_ms')) is not int or result['post_vad_ms'] * 32 > request['pcm_bytes']))):
            raise ValueError('invalid recorded PCM identity')
        validate_endpoint(result)
        if runner == 'paced' and result.get('status') == 'delivered' and result.get('capture_completed') is not True:
            raise ValueError('delivered result without capture')
        if runner == 'paced' and result.get('capture_completed') is True:
            trigger, stopped, terminal = (result.get('pretrigger_monotonic_ns'), result.get('stop_monotonic_ns'), result.get('terminal_monotonic_ns'))
            if any(type(value) is not int for value in (trigger, stopped, terminal)) or not start <= trigger <= stopped < terminal <= end:
                raise ValueError('request monotonic interval invalid')
    if runner == 'paced':
        if any(result.get('cohort') != request.get('cohort') or result.get('mode') != request.get('mode') for request, result in zip(requests, results)):
            raise ValueError('paced request mismatch')
        validate_paced_sequence(results, provenance['uid'])
    return dict(zip(ids, zip(requests, results)))


def validate_prior_cpu_evidence(prior, current_corpus, current_build):
    """Re-score source-bound prior CPU observations without executing historical artifacts."""
    root = pathlib.Path(__file__).resolve().parents[2]
    build = prior['build']
    revision = build['revision']
    current_revision = current_build['revision']
    if (build.get('model_profile', 'cpu') != 'cpu' or 'embedded_manifest_sha256' in build or
        not re.fullmatch(r'[0-9a-f]{40}', revision) or
        not re.fullmatch(r'[0-9a-f]{40}', current_revision) or
        not re.fullmatch(r'AMD Ryzen 5 7535HS(?: with Radeon Graphics)?', build['hardware']['cpu_model']) or
        build.get('gpu_uuid') != current_build.get('gpu_uuid') or
        not isinstance(build.get('source_build_attestation'), str) or not build['source_build_attestation'].strip()):
        raise ValueError('prior CPU source mismatch')
    try:
        ancestor = subprocess.run(['git', 'merge-base', '--is-ancestor', revision, current_revision], cwd=root,
                                  stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
        if ancestor.returncode != 0 or build['source_sha256'] != source_identity(revision):
            raise ValueError('prior CPU revision mismatch')
    except (subprocess.SubprocessError, OSError) as error:
        raise ValueError('prior CPU revision unavailable') from error
    def blob(name):
        try:
            return subprocess.check_output(['git', 'show', revision + ':' + name], cwd=root,
                                           stderr=subprocess.DEVNULL, timeout=30)
        except (subprocess.SubprocessError, OSError) as error:
            raise ValueError('prior CPU source unavailable') from error
    corpus_bytes = blob('acceptance/fixtures/golden/corpus.json')
    manifest = blob('models/reference-models.toml')
    original = json.loads(corpus_bytes)
    validate_corpus(original)
    pins = {row['name']: row['sha256'] for row in _manifest_rows(manifest)}
    if (hashlib.sha256(corpus_bytes).hexdigest() != build['corpus_sha256'] or
        hashlib.sha256(manifest).hexdigest() != build['manifest_sha256'] or build['artifacts'] != pins or
        manifest != selected_manifest('cpu')):
        raise ValueError('prior CPU artifact mismatch')
    overrides = prior.get('executable_paths', {})
    required_files = {'stream', 'paced', 'asr', 'voldctl', 'gpu_monitor'}
    for role in ('stream', 'paced', 'asr', 'voldctl', 'at49', 'gpu_monitor', 'stage_driver'):
        digest = build['executables'][role]
        if not HEX.fullmatch(digest):
            raise ValueError('prior executable unavailable or changed')
        if role in required_files:
            path = pathlib.Path(overrides.get(role, build['executable_paths'][role]))
            if not path.is_absolute() or not path.is_file() or file_digest(path) != digest:
                raise ValueError('prior executable unavailable or changed')
    baseline = prior['namespace_baseline']
    offline = prior['offline_models']
    _digest_checked(offline)
    if (offline.get('kind') != 'offline_models' or offline.get('model_profile', 'cpu') != 'cpu' or
        'embedded_manifest_sha256' in offline or
        offline.get('install_exit') != 0 or offline.get('verify_exit') != 0 or
        offline.get('binary_sha256') != build['executables']['voldctl'] or
        offline.get('pins_sha256') != build['manifest_sha256'] or
        offline.get('namespace_baseline_digest') != baseline['digest'] or
        not _unchanged_packet_counters(offline.get('packet_before'), offline.get('packet_after')) or
        any(offline.get(key) != value for key, value in build['hardware'].items())):
        raise ValueError('prior offline CPU installation mismatch')
    validate_namespace_baseline(baseline, offline)
    collections = prior['collections']
    if any('generation_before' in item or 'generation_after' in item for item in collections):
        raise ValueError('prior CPU generation mismatch')
    validate_unique_collections(collections)
    indexed = [_reference_collection(item, baseline, build) for item in collections]
    inventory = {(i, request['id'], request['case_id']) for i, collection in enumerate(collections)
                 for request in collection['requests'] if 'case_id' in request}
    refs = [(ref['collection'], ref['utterance_id'], ref['case_id']) for ref in prior['golden_refs']]
    if len(refs) != len(set(refs)) or set(refs) != inventory:
        raise ValueError('prior golden inventory mismatch')
    cases = {case['id']: case for case in original['clips']}
    runs = []
    for index, ident, case_id in refs:
        request, result = indexed[index][ident]
        case = cases[case_id]
        if (request.get('pcm_sha256') != case['pcm_sha256'] or request.get('pcm_bytes') != case['pcm_bytes'] or
            collections[index]['provenance']['profile'] != case['profile'] or request.get('cohort') == 'prime' or
            request.get('mode') != 'dictation' or result.get('mode') != 'dictation'):
            raise ValueError('prior golden fixture mismatch')
        runs.append({**result, 'case_id': case_id})
    if not qualifying_prior_accuracy_failure(original, current_corpus, runs):
        raise ValueError('prior CPU accuracy failure not established')
    return True


def validate_idle_memory(record, baseline, build):
    """Validate a held standalone stream and return its post-idle RSS."""
    _digest_checked(record)
    if record.get('kind') != 'stream_idle_memory' or record.get('mode') != 'reference':
        raise ValueError('missing stream idle memory observation')
    validate_namespace_baseline(baseline, record)
    if record.get('namespace_baseline_digest') != baseline['digest'] or any(record.get(k) != v for k, v in build['hardware'].items()):
        raise ValueError('idle memory provenance mismatch')
    if not _unchanged_packet_counters(record.get('packet_before'), record.get('packet_after')):
        raise ValueError('idle memory packet evidence missing')
    if record.get('binary_sha256') != build['executables']['stream'] or record.get('asr_sha256') != build['executables']['asr'] or record.get('llama_sha256') != build['artifacts']['llama-server']:
        raise ValueError('idle executable binding mismatch')
    prime, before, after = record['prime'], record['before'], record['after']
    if prime.get('status') != 'delivered' or prime.get('fallback_chunks') != 0 or prime.get('fallback_reason') is not None or type(prime.get('completed_ns')) is not int:
        raise ValueError('idle prime did not complete')
    if type(prime.get('pcm_sha256')) is not str or not HEX.fullmatch(prime['pcm_sha256']):
        raise ValueError('idle prime input missing')
    if (type(before.get('monotonic_ns')) is not int or type(after.get('monotonic_ns')) is not int or
        before['monotonic_ns'] < prime['completed_ns'] or after['monotonic_ns'] - before['monotonic_ns'] < 600_000_000_000):
        raise ValueError('idle interval incomplete')
    roles = record['roles']
    for sample in (before, after):
        processes = sample.get('processes')
        if sample.get('complete') is not True or not isinstance(processes, list) or not processes:
            raise ValueError('incomplete idle process tree')
        ids = set()
        for item in processes:
            if any(type(item.get(k)) is not int or item[k] <= 0 for k in ('pid', 'start_ticks', 'exe_dev', 'exe_ino')) or type(item.get('rss_bytes')) is not int or item['rss_bytes'] < 0 or item['pid'] in ids or any(item.get(k) != record[k] for k in ('uid', 'userns_inode', 'netns_inode')):
                raise ValueError('invalid idle process identity')
            ids.add(item['pid'])
    def find(sample, role):
        identity = roles[role]
        return [p for p in sample['processes'] if all(p.get(k) == identity.get(k) for k in ('pid', 'start_ticks', 'exe_dev', 'exe_ino'))]
    for role in ('root', 'asr', 'llama'):
        if len(find(before, role)) != 1: raise ValueError('missing primed process')
    if len({roles[x]['pid'] for x in ('root', 'asr', 'llama')}) != 3:
        raise ValueError('overlapping process identities')
    for role in ('root', 'asr'):
        if len(find(after, role)) != 1: raise ValueError('held process changed')
    if before['processes'][0]['pid'] != roles['root']['pid'] or after['processes'][0]['pid'] != roles['root']['pid']:
        raise ValueError('sampled tree root changed')
    if record.get('llama_pid_gone') is not True or find(after, 'llama') or any(p['pid'] == roles['llama']['pid'] for p in after['processes']):
        raise ValueError('llama remains live')
    for role, build_role in (('root', 'stream'), ('asr', 'asr')):
        st = os.stat(build['executable_paths'][build_role])
        if (roles[role]['exe_dev'], roles[role]['exe_ino']) != (st.st_dev, st.st_ino):
            raise ValueError('idle process executable mismatch')
    if (roles['llama']['exe_dev'], roles['llama']['exe_ino']) != (record['llama_dev'], record['llama_ino']):
        raise ValueError('idle llama executable mismatch')
    sockets = before.get('sockets', {})
    for name in ('asr.sock', 'llm.sock'):
        entry = sockets.get(name, {})
        if entry.get('socket') is not True or entry.get('mode') != 0o600 or entry.get('uid') != record['uid'] or type(entry.get('ino')) is not int or entry['ino'] <= 0:
            raise ValueError('primed socket invalid')
    if after.get('sockets', {}).get('asr.sock') != sockets['asr.sock'] or 'llm.sock' in after.get('sockets', {}):
        raise ValueError('idle socket transition missing')
    return {'idle_daemon_rss_bytes': find(after, 'root')[0]['rss_bytes'],
            'idle_tree_rss_bytes': sum(p['rss_bytes'] for p in after['processes'])}


def validate_cuda_generation(collection, manifest_sha256, pins):
    """Bind each observed worker to the same checked CUDA generation."""
    before = collection['generation_before']
    after = collection['generation_after']
    if (not isinstance(before, dict) or before != after or before.get('model_profile') != 'cuda' or
        before.get('manifest_sha256') != manifest_sha256 or before.get('server_sha256') != pins['llama-server'] or
        any(type(before.get(key)) is not int or before[key] <= 0 for key in ('server_dev', 'server_ino', 'asr_dev', 'asr_ino')) or
        (before.get('server_dev'), before.get('server_ino')) == (before.get('asr_dev'), before.get('asr_ino'))):
        raise ValueError('CUDA generation changed or unverified')
    saw_llama = False
    for result in collection['results']:
        if (result.get('mode') == 'dictation' and result.get('status') == 'delivered' and
            result.get('fallback_reason') is None and result.get('fallback_chunks') == 0):
            terminal = result.get('terminal_workers')
            if (not isinstance(terminal, dict) or any(not isinstance(terminal.get(role), dict) or
                any(type(terminal[role].get(key)) is not int or terminal[role][key] <= 0
                    for key in ('pid', 'start_ticks', 'exe_dev', 'exe_ino')) for role in ('asr', 'llm')) or
                terminal['asr']['pid'] == terminal['llm']['pid']):
                raise ValueError('successful CUDA worker identity missing')
            sockets = result.get('terminal_sockets')
            if not isinstance(sockets, dict):
                raise ValueError('successful CUDA sockets missing')
            for role in ('asr', 'llm'):
                socket_info = sockets.get(role)
                if (not isinstance(socket_info, dict) or socket_info.get('socket') is not True or
                    socket_info.get('uid') != collection['provenance']['uid'] or socket_info.get('mode') != 0o600 or
                    any(type(socket_info.get(key)) is not int or socket_info[key] <= 0 for key in ('dev', 'ino'))):
                    raise ValueError('successful CUDA socket identity invalid')
            if (sockets['asr']['dev'], sockets['asr']['ino']) == (sockets['llm']['dev'], sockets['llm']['ino']):
                raise ValueError('CUDA socket identities overlap')
            if result.get('cohort') == 'warm':
                warm = result.get('warm_observation') or {}
                if warm.get('workers') != terminal or warm.get('sockets') != sockets:
                    raise ValueError('CUDA warm worker changed during request')
        warm = result.get('warm_observation') or {}
        for workers in (result.get('terminal_workers'), warm.get('workers')):
            if not isinstance(workers, dict):
                continue
            for role, prefix in (('asr', 'asr'), ('llm', 'server')):
                worker = workers.get(role)
                if worker is None:
                    continue
                if (not isinstance(worker, dict) or
                    worker.get('exe_dev') != before[prefix + '_dev'] or worker.get('exe_ino') != before[prefix + '_ino']):
                    raise ValueError('CUDA worker generation mismatch')
                if role == 'llm':
                    saw_llama = True
    if not saw_llama:
        raise ValueError('CUDA managed worker not observed')
    return True


def validate_cuda_worker_observations(collection):
    """Observe each successful worker/socket generation during one of its requests."""
    provenance = collection['provenance']
    samples = collection['process_samples']
    starts = [sample['started_ns'] for sample in samples]
    if starts != sorted(starts):
        raise ValueError('invalid process observation ordering')
    observed = set()
    required = set()
    for result in collection['results']:
        if (result.get('mode') != 'dictation' or result.get('status') != 'delivered' or
            result.get('fallback_reason') is not None or result.get('fallback_chunks') != 0):
            continue
        workers, sockets = result['terminal_workers'], result['terminal_sockets']
        key = tuple(workers[role][field] for role in ('asr', 'llm') for field in ('pid', 'start_ticks', 'exe_dev', 'exe_ino')) + tuple(
            sockets[role][field] for role in ('asr', 'llm') for field in ('dev', 'ino'))
        required.add(key)
        if key in observed:
            continue
        begin, end = result.get('pretrigger_monotonic_ns'), result.get('terminal_monotonic_ns')
        if type(begin) is not int or type(end) is not int or begin >= end:
            raise ValueError('CUDA request interval missing')
        for sample in samples[bisect.bisect_left(starts, begin):]:
            if sample['started_ns'] > end:
                break
            if sample.get('complete') is not True or sample['monotonic_ns'] > end:
                continue
            processes = sample.get('processes')
            if not isinstance(processes, list) or not processes or processes[0].get('pid') in (workers['asr']['pid'], workers['llm']['pid']):
                continue
            matches = True
            for role in ('asr', 'llm'):
                worker = workers[role]
                found = [p for p in processes if p.get('pid') == worker['pid']]
                if (len(found) != 1 or any(found[0].get(field) != worker[field] for field in ('pid', 'start_ticks', 'exe_dev', 'exe_ino')) or
                    any(found[0].get(field) != provenance[field] for field in ('uid', 'userns_inode', 'netns_inode')) or
                    sample.get('sockets', {}).get(role + '.sock') != sockets[role]):
                    matches = False
                    break
            if matches:
                observed.add(key)
                break
    if not required or required != observed:
        raise ValueError('CUDA worker launch not independently observed')
    return True


def cuda_residency_evidence(collection, gpu_uuid, *, required=True):
    """Return a same-sample two-worker peak bracketed by stable process observations."""
    provenance = collection['provenance']
    if provenance.get('gpu_uuid') != gpu_uuid:
        raise ValueError('GPU identity mismatch')
    process_samples = collection['process_samples']
    gpu_samples = collection['gpu_samples']
    requests, results = collection['requests'], collection['results']
    if len(requests) != len(results) or not process_samples or not gpu_samples:
        raise ValueError('missing residency observations')
    starts = [sample['started_ns'] for sample in process_samples]
    ends = [sample['monotonic_ns'] for sample in process_samples]
    if (any(type(a) is not int or type(b) is not int or a > b for a, b in zip(starts, ends)) or
        starts != sorted(starts) or ends != sorted(ends) or
        any(end > start for end, start in zip(ends, starts[1:]))):
        raise ValueError('invalid process intervals')

    def stable(sample, warm):
        if sample.get('complete') is not True:
            return False
        for role in ('asr', 'llm'):
            worker = warm['workers'][role]
            matches = [p for p in sample['processes'] if p.get('pid') == worker['pid']]
            if len(matches) != 1 or any(matches[0].get(k) != worker[k] for k in ('pid', 'start_ticks', 'exe_dev', 'exe_ino')):
                return False
            if any(matches[0].get(k) != provenance[k] for k in ('uid', 'userns_inode', 'netns_inode')):
                return False
            if sample['sockets'].get(role + '.sock') != warm['sockets'][role]:
                return False
        return True

    peak = 0
    for request, result in zip(requests, results):
        if (request.get('id') != result.get('utterance_id') or request.get('mode') != 'dictation' or
            request.get('cohort') != 'warm' or result.get('cohort') != 'warm' or result.get('mode') != 'dictation' or
            result.get('status') != 'delivered' or result.get('fallback_reason') is not None or
            result.get('fallback_chunks') != 0):
            continue
        warm = result.get('warm_observation')
        try:
            validate_warm_observation(warm, provenance['uid'])
            if result.get('terminal_workers') != warm['workers'] or result.get('terminal_sockets') != warm['sockets']:
                continue
            stop, terminal, duration = result['stop_monotonic_ns'], result['terminal_monotonic_ns'], result['stop_to_stage2_done_us']
            if any(type(x) is not int for x in (stop, terminal, duration)) or duration <= 0:
                continue
            end_active = min(terminal, stop + duration * 1000)
            for gpu in gpu_samples:
                start, end = gpu['start_ns'], gpu['end_ns']
                if (type(start) is not int or type(end) is not int or not stop <= start < end <= end_active or
                    gpu.get('product_name') != 'NVIDIA GeForce RTX 2050'):
                    continue
                before = bisect.bisect_right(ends, start) - 1
                after = bisect.bisect_left(starts, end)
                if (before < 0 or after >= len(process_samples) or
                    start - ends[before] > 250_000_000 or starts[after] - end > 250_000_000 or
                    not stable(process_samples[before], warm) or not stable(process_samples[after], warm)):
                    continue
                allocations = gpu['process_bytes']
                sizes = [allocations.get(str(warm['workers'][role]['pid'])) for role in ('asr', 'llm')]
                device = gpu['device_bytes']
                if any(type(size) is not int or size <= 0 for size in sizes) or type(device) is not int or sum(sizes) > device:
                    continue
                peak = max(peak, sum(sizes))
        except (KeyError, TypeError, ValueError, IndexError):
            continue
    if peak <= 0 and required:
        raise ValueError('CUDA worker co-residency not observed')
    return peak


def _reference_memory(collections, used_collections, bench_runs, build):
    device_peak = owned_peak = active_rss = daemon_rss = 0
    for index in used_collections:
        collection = collections[index]; provenance = collection['provenance']
        if provenance.get('gpu_monitor_sha256') != build['executables']['gpu_monitor'] or provenance.get('gpu_uuid') != build['gpu_uuid']:
            raise ValueError('GPU monitor identity missing')
        process_samples = collection['process_samples']; gpu_samples = collection.get('gpu_samples')
        if not isinstance(gpu_samples, list) or len(gpu_samples) < 2:
            raise ValueError('GPU observations missing')
        if (not 0 <= gpu_samples[0].get('start_ns', -1) - collection['started_ns'] <= 3_000_000_000 or
            not 0 <= collection['finished_ns'] - gpu_samples[-1].get('start_ns', -1) <= 3_000_000_000):
            raise ValueError('GPU lifetime not sampled')
        intervals = [(run.get('pretrigger_monotonic_ns'), run.get('terminal_monotonic_ns')) for run in bench_runs
                     if int(run['id'].split(':', 1)[0]) == index and run.get('status') != 'cancelled']
        if not intervals or any(type(a) is not int or type(b) is not int or a > b for a, b in intervals):
            raise ValueError('missing active memory intervals')
        active_samples = [sample for sample in process_samples if any(a <= sample['monotonic_ns'] <= b for a, b in intervals)]
        if not active_samples: raise ValueError('active RSS missing')
        for sample in active_samples:
            processes = sample['processes']
            active_rss = max(active_rss, sum(item['rss_bytes'] for item in processes))
            daemon_rss = max(daemon_rss, processes[0]['rss_bytes'])
        previous = None
        stamps = [sample['monotonic_ns'] for sample in process_samples]
        for gpu in gpu_samples:
            start, end = gpu.get('start_ns'), gpu.get('end_ns')
            if (type(start) is not int or type(end) is not int or not 0 <= end - start <= 500_000_000 or
                (previous is not None and not 0 < start - previous <= 3_000_000_000) or
                type(gpu.get('device_bytes')) is not int or gpu['device_bytes'] < 0 or not isinstance(gpu.get('process_bytes'), dict) or
                gpu.get('product_name') != 'NVIDIA GeForce RTX 2050'):
                raise ValueError('GPU sampling incomplete')
            previous = start
            middle = (start + end) // 2
            position = bisect.bisect_left(stamps, middle)
            candidates = process_samples[max(0, position - 1):min(len(stamps), position + 1)]
            tree = min(candidates, key=lambda sample: abs(sample['monotonic_ns'] - middle))
            if abs(tree['monotonic_ns'] - middle) > 250_000_000:
                raise ValueError('GPU and process observations not concurrent')
            allocations = gpu['process_bytes']
            if any(not isinstance(pid, str) or not pid.isdecimal() or type(size) is not int or size < 0 for pid, size in allocations.items()):
                raise ValueError('invalid GPU allocation')
            device_peak = max(device_peak, gpu['device_bytes'])
            owned_peak = max(owned_peak, sum(allocations.get(str(item['pid']), 0) for item in tree['processes']))
    if device_peak <= 0 or owned_peak <= 0 or owned_peak > device_peak:
        raise ValueError('owned GPU allocation not observed')
    return {'device_vram_sampled_peak_bytes': device_peak, 'owned_vram_sampled_peak_bytes': owned_peak,
            'active_tree_rss_sampled_peak_bytes': active_rss, 'paced_root_rss_sampled_peak_bytes': daemon_rss}


def _verify_reference_evidence(evidence):
    _digest_checked(evidence)
    if evidence.get('schema') != 1:
        raise ValueError('unknown evidence schema')
    root = pathlib.Path(__file__).resolve().parents[2]
    corpus_path = root / 'acceptance/fixtures/golden/corpus.json'
    corpus = json.loads(corpus_path.read_text())
    validate_corpus(corpus)
    build = evidence['build']
    profile = build.get('model_profile', 'cpu')
    if profile not in ('cpu', 'cuda'):
        raise ValueError('invalid reference model profile')
    if profile == 'cuda' and ('prior_cpu' not in evidence or 'embedded_manifest_sha256' not in build):
        raise ValueError('CUDA reference qualification evidence missing')
    if profile == 'cpu' and (evidence.get('prior_cpu') is not None or 'embedded_manifest_sha256' in build or
                             evidence.get('offline_models', {}).get('model_profile', 'cpu') != 'cpu' or
                             any('generation_before' in c or 'generation_after' in c for c in evidence.get('collections', []))):
        raise ValueError('CPU reference profile evidence mismatch')
    if (not re.fullmatch(r'AMD Ryzen 5 7535HS(?: with Radeon Graphics)?', build['hardware']['cpu_model']) or
        not re.fullmatch(r'[0-9a-f-]{36}', build['hardware']['boot_id'])):
        raise ValueError('reference CPU identity missing')
    manifest = selected_manifest(profile)
    manifest_digest = hashlib.sha256(manifest).hexdigest()
    artifacts = _manifest_rows(manifest)
    pins = {item['name']: item['sha256'] for item in artifacts}
    if (build['source_sha256'] != source_identity() or build['corpus_sha256'] != file_digest(corpus_path) or
        build['manifest_sha256'] != manifest_digest or build['artifacts'] != pins or
        (profile == 'cuda' and build.get('embedded_manifest_sha256') != manifest_digest) or
        not re.fullmatch(r'[0-9a-f]{40}', build['revision']) or not isinstance(build.get('source_build_attestation'), str) or not build['source_build_attestation'].strip()):
        raise ValueError('source or artifact binding mismatch')
    executables = build['executables']
    executable_paths = build['executable_paths']
    for role in ('stream', 'paced', 'asr', 'voldctl', 'at49', 'gpu_monitor', 'stage_driver'):
        if not isinstance(executables.get(role), str) or not HEX.fullmatch(executables[role]):
            raise ValueError('executable identity missing')
        path = pathlib.Path(executable_paths[role])
        if not path.is_absolute() or not path.is_file() or file_digest(path) != executables[role]:
            raise ValueError('executable artifact unavailable or changed')
    revision_check = subprocess.run(['git', 'cat-file', '-e', build['revision'] + '^{commit}'], cwd=root,
                                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
    if revision_check.returncode != 0:
        raise ValueError('build revision unavailable')
    if build['source_sha256'] != source_identity(build['revision']):
        raise ValueError('build revision source mismatch')
    baseline = evidence['namespace_baseline']
    collections = evidence['collections']
    if not isinstance(collections, list) or not collections:
        raise ValueError('missing collections')
    validate_unique_collections(collections)
    indexed = [_reference_collection(item, baseline, build) for item in collections]
    if profile == 'cuda':
        validate_prior_cpu_evidence(evidence['prior_cpu'], corpus, build)
        validate_unique_collections(evidence['prior_cpu']['collections'] + collections)
        asr_stat = os.stat(executable_paths['asr'])
        for collection in collections:
            if collection['provenance'].get('runner') != 'paced':
                raise ValueError('CUDA reference requires paced collections')
            validate_cuda_generation(collection, manifest_digest, pins)
            validate_cuda_worker_observations(collection)
            generation = collection['generation_before']
            if (generation['asr_dev'], generation['asr_ino']) != (asr_stat.st_dev, asr_stat.st_ino):
                raise ValueError('CUDA ASR executable identity mismatch')
    expected_golden, expected_bench = set(), set()
    for index, collection in enumerate(collections):
        for request in collection['requests']:
            key = (index, request['id'])
            if request.get('cohort') == 'prime':
                if 'case_id' in request or 'band' in request: raise ValueError('prime cannot be scored')
                continue
            if 'case_id' not in request and 'band' not in request:
                raise ValueError('unclassified measured request')
            if 'case_id' in request: expected_golden.add((*key, request['case_id']))
            if 'band' in request: expected_bench.add((*key, request['band']))
    golden_inventory = [(ref['collection'], ref['utterance_id'], ref['case_id']) for ref in evidence['golden_refs']]
    bench_inventory = [(ref['collection'], ref['utterance_id'], ref['band']) for ref in evidence['benchmark_refs']]
    if (len(golden_inventory) != len(set(golden_inventory)) or set(golden_inventory) != expected_golden or
        len(bench_inventory) != len(set(bench_inventory)) or set(bench_inventory) != expected_bench):
        raise ValueError('result inventory mismatch')
    fixture_lengths = {}
    for collection in collections:
        for request in collection['requests']:
            digest, length = request['pcm_sha256'], request['pcm_bytes']
            if digest in fixture_lengths and fixture_lengths[digest] != length:
                raise ValueError('inconsistent PCM digest and length')
            fixture_lengths[digest] = length
    def lookup(ref):
        index, ident = ref['collection'], ref['utterance_id']
        if type(index) is not int or not 0 <= index < len(indexed) or type(ident) is not int:
            raise ValueError('invalid result reference')
        return collections[index], *indexed[index][ident]
    cases = {case['id']: case for case in corpus['clips']}
    golden_runs, dictation_runs = [], {}
    for ref in evidence['golden_refs']:
        collection, request, result = lookup(ref)
        case = cases[ref['case_id']]
        if (request.get('pcm_sha256') != case['pcm_sha256'] or request.get('pcm_bytes') != case['pcm_bytes'] or
            collection['provenance']['profile'] != case['profile'] or request.get('cohort') == 'prime' or
            (profile == 'cuda' and (request.get('mode') != 'dictation' or result.get('mode') != 'dictation'))):
            raise ValueError('golden fixture binding mismatch')
        row = {**result, 'case_id': case['id'], 'pcm_sha256': request['pcm_sha256']}
        if 'eligibility_replay' in ref:
            row['eligibility_replay'] = ref['eligibility_replay']; row['capture_observed'] = result.get('capture_completed') is True
        golden_runs.append(row)
        dictation_runs[(ref['collection'], ref['utterance_id'])] = row
    golden = score_golden(corpus, golden_runs, evidence.get('replay_pins'))
    rule = evidence['at33']; _digest_checked(rule)
    if rule.get('kind') != 'at33_stage' or rule.get('binary_sha256') != executables['stage_driver'] or rule.get('corpus_sha256') != file_digest(corpus_path) or rule.get('source_sha256') != file_digest(root / 'acceptance/m1/driver/src/main.rs') or not verify_rule_runs(corpus, rule.get('rows')):
        raise ValueError('Rule-Cleaner safety failed')
    actual_raw = {run['case_id']: run['raw_asr'] for run in golden_runs}
    if any(row['input'] != actual_raw[row['case_id']] for row in rule['rows']):
        raise ValueError('Rule-Cleaner input is not the observed ASR')
    faults = evidence['stage_faults']; _digest_checked(faults)
    if faults.get('kind') != 'stage_faults' or faults.get('binary_sha256') != executables['stage_driver'] or faults.get('source_sha256') != file_digest(root / 'acceptance/m1/driver/src/main.rs'):
        raise ValueError('fault runner identity mismatch')
    a, b = faults['results']['at34c'], faults['results']['at43a']
    at34_count = at34_token_count(a['input'], _manifest_rows(selected_manifest('cpu')), (root / 'acceptance/m1/at34c-token-count.txt').read_bytes())
    if (a['asr_adapter'] != 'injected' or a['rule_asr_adapter'] != 'injected' or a['rule_fallback_chunks'] != 0 or a['rule_total_chunks'] != 1 or a['duration_ms'] < 60000 or a['profile'] != 'default' or a['input'] != AT34_TRANSCRIPT or a['rule_output'] != a['output'] or a['output'].strip() != AT34_TRANSCRIPT or not rule_safety(a['input'], a['output']) or a['requests'] != 0 or a['fallback_reason'] != 'llm_unavailable' or a['fallback_chunks'] != 1 or a['total_chunks'] != 1 or
        at34_count <= 300 or
        b['asr_adapter'] != 'injected' or b['output'] != b['rule_output'] or 'REJECTED_CANARY' in b['output'] or b['fallback_reason'] != 'truncated' or b['fallback_chunks'] < 1 or b['completion_requests'] != 1):
        raise ValueError('controlled stage fault failed')
    models = evidence['offline_models']; _digest_checked(models)
    if (models['kind'] != 'offline_models' or models['install_exit'] != 0 or models['verify_exit'] != 0 or
        models['binary_sha256'] != executables['voldctl'] or models['pins_sha256'] != manifest_digest or
        models.get('model_profile', 'cpu') != profile or
        (profile == 'cuda' and models.get('embedded_manifest_sha256') != manifest_digest) or
        not _unchanged_packet_counters(models['packet_before'], models['packet_after']) or models['namespace_baseline_digest'] != baseline['digest']):
        raise ValueError('offline install/verify failed')
    validate_namespace_baseline(baseline, models)
    if any(models.get(key) != value for key, value in build['hardware'].items()):
        raise ValueError('offline install machine mismatch')
    at49 = evidence['at49']; _digest_checked(at49)
    if (at49['kind'] != 'native_at49' or at49['binary_sha256'] != executables['at49'] or at49['worker_sha256'] != executables['asr'] or at49['pcm_sha256'] not in {case['pcm_sha256'] for case in corpus['clips']} or
        at49['source_sha256'] != file_digest(root / 'acceptance/m1/driver/src/bin/at49.rs') or at49['switch_template_sha256'] != file_digest(root / 'acceptance/m1/at49_switch.py.in') or
        at49['namespace_baseline_digest'] != baseline['digest'] or not _unchanged_packet_counters(at49['packet_before'], at49['packet_after']) or at49['first_status'] != 'asr_timeout' or at49['next_start'] != 'recording' or at49['second_status'] != 'delivered' or
        any(at49.get(key) is not True for key in ('first_pcm_removed', 'second_pcm_removed', 'real_worker_exec', 'sockets_removed')) or
        type(at49['request_to_terminal_us']) is not int or not 0 <= at49['request_to_terminal_us'] <= 4_000_000 or
        type(at49['asr_stage_us']) is not int or not 0 <= at49['asr_stage_us'] <= 4_000_000):
        raise ValueError('AT-49 failed')
    validate_namespace_baseline(baseline, at49)
    if any(at49.get(key) != value for key, value in build['hardware'].items()):
        raise ValueError('AT-49 machine mismatch')
    bench_runs, used_collections = [], set()
    for ref in evidence['benchmark_refs']:
        collection, request, result = lookup(ref)
        if collection['provenance']['runner'] != 'paced' or request.get('cohort') == 'prime':
            raise ValueError('invalid benchmark provenance')
        if (ref['band'] == 'command') != (request.get('mode') == 'command') or result.get('mode') != request.get('mode'):
            raise ValueError('benchmark mode and band mismatch')
        if result.get('status') != 'cancelled' and result.get('capture_observed') is not False and (result.get('capture_completed') is not True or result.get('paced_capture_us', -1) < result.get('requested_samples', 0) * 1_000_000 // 16_000):
            raise ValueError('unpaced capture')
        used_collections.add(ref['collection'])
        row = {**result, 'id': f"{ref['collection']}:{ref['utterance_id']}", 'band': ref['band'],
               'uid': collection['provenance']['uid'], 'pcm_sha256': request['pcm_sha256']}
        if 'eligibility_replay' in ref:
            row['eligibility_replay'] = ref['eligibility_replay']; row['capture_observed'] = result.get('capture_completed') is True
        bench_runs.append(row)
        if ref['band'] != 'command':
            key = (ref['collection'], ref['utterance_id'])
            if key in dictation_runs and dictation_runs[key].get('eligibility_replay') != row.get('eligibility_replay'):
                raise ValueError('inconsistent replay reference')
            dictation_runs[key] = row
    overall_completion = completion_report(dictation_runs, evidence.get('replay_pins'))
    try:
        timings = benchmark(bench_runs, evidence.get('replay_pins'))
        memory_runs = list(bench_runs)
        memory_collections = set(used_collections)
        if profile == 'cuda':
            for index, collection in enumerate(collections):
                if index in memory_collections:
                    continue
                for result in collection['results']:
                    if result.get('cohort') != 'prime' and result.get('status') != 'cancelled':
                        memory_runs.append({**result, 'id': f"{index}:{result['utterance_id']}"})
                memory_collections.add(index)
        memory = _reference_memory(collections, memory_collections, memory_runs, build)
        if profile == 'cuda':
            concurrent = max(cuda_residency_evidence(collection, build['gpu_uuid'], required=False) for collection in collections)
            if concurrent <= 0:
                raise ValueError('CUDA worker co-residency not observed')
            memory['concurrent_worker_vram_sampled_peak_bytes'] = concurrent
    except (ValueError, KeyError, TypeError, IndexError):
        return {'reference_pass': False, 'status': 'missing benchmark observations', 'golden': golden, 'completion': overall_completion}
    try:
        idle_record = evidence['idle_memory']
        if idle_record['prime']['pcm_sha256'] not in {case['pcm_sha256'] for case in corpus['clips']}:
            raise ValueError('idle prime not in golden corpus')
        idle_memory = validate_idle_memory(idle_record, baseline, build)
    except (ValueError, KeyError, TypeError, IndexError, OSError, AttributeError):
        idle_memory = {'idle_daemon_rss_bytes': None, 'idle_tree_rss_bytes': None}
    memory.update(idle_memory)
    decisions = evidence.get('decisions') or {}
    dispositions = decisions.get('oq03') or {}
    figures = {'warm_short_p50': timings['warm']['short']['p50_us'], 'warm_short_p95': timings['warm']['short']['p95_us'],
               'warm_medium_p50': timings['warm']['medium']['p50_us'], 'warm_medium_p95': timings['warm']['medium']['p95_us'],
               'warm_long_p50': timings['warm']['long']['p50_us'], 'warm_long_p95': timings['warm']['long']['p95_us'],
               'warm_long_chunk_p50': timings['warm']['long']['chunk_p50_us'], 'warm_long_chunk_p95': timings['warm']['long']['chunk_p95_us'],
               'warm_command_p50': timings['warm']['command']['p50_us'], 'warm_command_p95': timings['warm']['command']['p95_us'],
               'cold_p50': timings['controlled_cold']['short']['p50_us'], 'cold_p95': timings['controlled_cold']['short']['p95_us'],
               'actual_idle_samples': timings['actual_idle']['short']['samples_us'], **{k: v for k, v in memory.items() if v is not None}}
    targets = {'warm_short_p50': 1050000, 'warm_short_p95': 1750000,
               'warm_medium_p50': 2450000, 'warm_medium_p95': 3950000,
               'warm_command_p50': 4450000, 'warm_command_p95': 8450000,
               'cold_p50': 3950000, 'cold_p95': 3950000,
               'device_vram_sampled_peak_bytes': 3200000000,
               'active_tree_rss_sampled_peak_bytes': 2200000000}
    comparisons = {name: {'value': figures[name], 'target': target,
                          'within_target': figures[name] <= target,
                          'unit': 'bytes' if name.endswith('_bytes') else 'us'}
                   for name, target in targets.items()}
    tree_idle = memory['idle_tree_rss_bytes']
    comparisons['idle_tree_rss_bytes'] = {'value': tree_idle, 'target': 150000000, 'unit': 'bytes',
                                           'within_target': tree_idle <= 150000000 if tree_idle is not None else None}
    daemon_idle = memory['idle_daemon_rss_bytes']
    comparisons['idle_daemon_rss_bytes'] = {'value': daemon_idle, 'target': 30000000, 'unit': 'bytes',
                                             'within_target': daemon_idle < 30000000 if daemon_idle is not None else None}
    comparisons['actual_idle_samples'] = {'value': figures['actual_idle_samples'], 'target': 3950000,
                                          'within_target': all(x <= 3950000 for x in figures['actual_idle_samples']), 'unit': 'us'}
    long_runs = [r for r in bench_runs if r['band'] == 'long' and r['cohort'] == 'warm' and r.get('stop_to_stage2_done_us') is not None]
    comparisons['warm_long_total'] = {'runs': len(long_runs), 'misses': sum(r['stop_to_stage2_done_us'] > r['total_chunks'] * 6000000 - 50000 for r in long_runs),
                                      'target': 'N * 6000000 - 50000', 'unit': 'us'}
    pending, unresolved = [], []
    for name, value in figures.items():
        decision = dispositions.get(name)
        if not isinstance(decision, dict) or decision.get('disposition') not in ('accepted', 'optimize', 'optimization_completed') or decision.get('measurement_digest') != record_digest({'name': name, 'value': value}) or not isinstance(decision.get('owner'), str) or not decision['owner'].strip():
            unresolved.append(name)
            continue
        if decision['disposition'] == 'optimization_completed' and (not isinstance(decision.get('prior_measurement_digest'), str) or not HEX.fullmatch(decision['prior_measurement_digest']) or decision['prior_measurement_digest'] == decision['measurement_digest'] or not isinstance(decision.get('resolution'), str) or not decision['resolution'].strip()):
            unresolved.append(name)
            continue
        if decision['disposition'] == 'optimize': pending.append(name)
    accuracy_ok = golden['accuracy_pass'] and overall_completion['pass']
    oq01_resolved = decisions.get('oq01') == ('1.5B-cuda' if profile == 'cuda' else '0.5B-cpu')
    if daemon_idle is None: unresolved.extend(('idle_daemon_rss_bytes', 'idle_tree_rss_bytes'))
    status = ('accuracy or completion failed' if not accuracy_ok else
              'owner decisions pending' if unresolved or not oq01_resolved else
              'optimization pending' if pending else 'verified')
    return {'reference_pass': accuracy_ok and oq01_resolved and not unresolved and not pending, 'status': status,
            'golden': golden, 'completion': overall_completion, 'timings': timings, 'memory': memory,
            'comparisons': comparisons, 'owner_dispositions': dispositions, 'oq01_resolved': oq01_resolved,
            'unresolved_dispositions': unresolved, 'pending_optimization': pending, 'at34c_token_count': at34_count}


def verify_evidence(evidence):
    if not isinstance(evidence, dict) or evidence.get('mode') != 'reference':
        return {'reference_pass': False, 'status': 'missing reference evidence'}
    try:
        return _verify_reference_evidence(evidence)
    except (OSError, ValueError, TypeError, KeyError, IndexError, AttributeError, OverflowError):
        return {'reference_pass': False, 'status': 'invalid or incomplete reference evidence'}
