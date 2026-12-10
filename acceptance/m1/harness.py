#!/usr/bin/env python3
"""Offline M1 evidence validation primitives. No model output is logged."""
import collections
import json
import os
import pathlib
import re
import subprocess
import tempfile

CATEGORIES = ('negation', 'number', 'identifier', 'literal_like', 'self_correction')
PROFILES = ('code', 'prompt', 'document')
HEX = re.compile(r'^[0-9a-f]{64}$')
TOKEN = re.compile(r"--[\w-]+|[\w]+(?:[-_][\w]+)*", re.UNICODE)


def words(text):
    return TOKEN.findall(text.casefold())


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


def golden_case(case, output, raw_asr):
    """Conservative contextual oracle: compare all lexical tokens, not a substring."""
    if not isinstance(output, str) or not isinstance(raw_asr, str):
        return False
    if words(output) != words(case['oracle']):
        return False
    if case['category'] == 'identifier':
        for value in case['required']:
            if value.startswith('--') and not re.search(r'(?<![\w-])' + re.escape(value) + r'(?![\w-])', output):
                return False
    if case['category'] == 'profile':
        trimmed, original = output.strip(), raw_asr.strip()
        if not trimmed or not original:
            return False
        if case['profile'] == 'code':
            if trimmed[0].isupper() != original[0].isupper():
                return False
            if bool(re.search(r'[.!?]$', trimmed)) != bool(re.search(r'[.!?]$', original)):
                return False
        elif not trimmed[0].isupper() or not re.search(r'[.!?]$', trimmed):
            return False
    return True


def classify_provisional(value, target):
    if not isinstance(value, (float, int)) or value < 0 or not isinstance(target, (float, int)) or target < 0:
        raise ValueError('invalid provisional measurement')
    return 'owner_decision_required'


def completion(runs):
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
            if type(total) is not int or total < fallback or (status == 'delivered' and total < 1) or (fallback > 0) != (reason is not None):
                raise ValueError('inconsistent fallback observation')
        if status != 'cancelled' and duration >= 150:
            eligible += 1
            if status == 'delivered' and fallback == 0:
                completed += 1
    return completed, eligible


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
            command = ['cargo', 'run', '--quiet', '--offline', '--locked', '--manifest-path',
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


def score_golden(corpus, runs):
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
    completed, eligible = completion(runs)
    totals = collections.Counter()
    failures = collections.Counter()
    edits = word_count = 0
    for case in corpus['clips']:
        run = by_id[case['id']]
        label = case['profile'] if case['category'] == 'profile' else case['category']
        totals[label] += 1
        raw = run['raw_asr']
        if not isinstance(raw, str):
            raise ValueError('missing raw ASR observation')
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
            'raw_wer_edits': edits, 'raw_wer_words': word_count,
            'completed': completed, 'eligible': eligible,
            'completion_pass': eligible > 0 and completed * 10 >= eligible * 9}


def verify_evidence(evidence):
    # A reference gate can only pass after each required independent evidence
    # class and owner decision is present. Empty/self-test data never qualifies.
    if not isinstance(evidence, dict) or evidence.get('mode') != 'reference':
        return {'reference_pass': False, 'status': 'missing reference evidence'}
    return {'reference_pass': False, 'status': 'missing independently verified measurements'}
