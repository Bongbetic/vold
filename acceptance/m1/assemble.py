#!/usr/bin/env python3
"""Create private source snapshots and assemble offline reference observations."""
import argparse
import hashlib
import json
import os
import pathlib
import re
import stat
import subprocess
import sys
import tomllib
import harness

ROOT = pathlib.Path(__file__).resolve().parents[2]
ROLES = ('stream', 'paced', 'asr', 'voldctl', 'at49', 'gpu_monitor', 'stage_driver')

def read_private(path, budget=None):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(fd, 'r') as stream:
        meta = os.fstat(stream.fileno())
        if not stat.S_ISREG(meta.st_mode) or meta.st_uid != os.geteuid() or stat.S_IMODE(meta.st_mode) != 0o600 or meta.st_size > 50_000_000:
            raise ValueError('unsafe observation file')
        raw = stream.buffer.read(50_000_001)
        if len(raw) > 50_000_000:
            raise ValueError('oversized observation file')
        if budget is not None:
            budget[0] -= len(raw)
            if budget[0] < 0:
                raise ValueError('aggregate inputs too large')
        return json.loads(raw)

def write_private(directory, name, value, limit=None):
    directory = harness._private_directory(directory)
    if pathlib.PurePath(name).name != name or name in ('.', '..'):
        raise ValueError('invalid output name')
    fd = os.open(directory / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    try:
        with os.fdopen(fd, 'wb') as stream:
            size = 0
            encoder = json.JSONEncoder(sort_keys=True, separators=(',', ':'), allow_nan=False)
            for part in encoder.iterencode(value):
                data = part.encode('utf-8'); size += len(data)
                if limit is not None and size + 1 > limit:
                    raise ValueError('aggregate evidence too large')
                stream.write(data)
            stream.write(b'\n')
    except Exception:
        (directory / name).unlink(missing_ok=True)
        raise

def snapshot(args):
    paths = {role: str(getattr(args, role)) for role in ROLES}
    if any(not pathlib.Path(path).is_absolute() or not pathlib.Path(path).is_file() for path in paths.values()):
        raise ValueError('absolute executable artifacts required')
    if not re.fullmatch(r'GPU-[0-9A-Fa-f-]+', args.gpu_uuid) or not args.attestation.strip():
        raise ValueError('missing build attestation or GPU identity')
    model_profile = getattr(args, 'model_profile', 'cpu')
    manifest = harness.selected_manifest(model_profile)
    if model_profile == 'cuda':
        before_cli = harness.file_digest(paths['voldctl'])
        harness.check_embedded_manifest(paths['voldctl'], model_profile)
        if before_cli != harness.file_digest(paths['voldctl']):
            raise ValueError('model CLI changed')
    artifacts = {row['name']: row['sha256'] for row in tomllib.loads(manifest.decode())['artifacts']}
    revision = subprocess.check_output(['git','rev-parse','HEAD'], cwd=ROOT, text=True).strip()
    source = harness.source_identity()
    if source != harness.source_identity(revision):
        raise ValueError('source differs from recorded revision')
    build = {'source_sha256':source, 'revision':revision,
             'corpus_sha256':harness.file_digest(ROOT/'acceptance/fixtures/golden/corpus.json'),
             'manifest_sha256':hashlib.sha256(manifest).hexdigest(), 'artifacts':artifacts,
             'gpu_uuid':args.gpu_uuid, 'hardware':harness.host_identity(), 'source_build_attestation':args.attestation,
             'executable_paths':paths, 'executables':{role:harness.file_digest(path) for role,path in paths.items()}}
    if model_profile == 'cuda':
        if build['executables']['voldctl'] != before_cli: raise ValueError('model CLI changed')
        build['model_profile'] = model_profile
        build['embedded_manifest_sha256'] = hashlib.sha256(manifest).hexdigest()
    if source != harness.source_identity() or revision != subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip():
        raise ValueError('source changed during snapshot')
    write_private(args.directory, args.output, build)
    print('private source and executable snapshot written')

def assemble(args):
    budget = [harness.MAX_EVIDENCE_BYTES]
    def read(path): return read_private(path, budget=budget)
    spec = read(args.plan)
    build = read(spec['build'])
    if build['source_sha256'] != harness.source_identity():
        raise ValueError('source changed since build snapshot')
    collections = [read(path) for path in spec['collections']]
    harness.validate_unique_collections(collections)
    golden_refs, benchmark_refs = [], []
    for index, collection in enumerate(collections):
        for request in collection['requests']:
            ref = {'collection':index, 'utterance_id':request['id']}
            if 'case_id' in request:
                golden_refs.append({**ref, 'case_id':request['case_id']})
            if 'band' in request:
                benchmark_refs.append({**ref, 'band':request['band']})
    package = {'schema':1, 'mode':'reference', 'build':build,
               'namespace_baseline':read(spec['namespace_baseline']), 'collections':collections,
               'golden_refs':golden_refs, 'benchmark_refs':benchmark_refs,
               'at33':read(spec['at33']), 'stage_faults':read(spec['stage_faults']),
               'offline_models':read(spec['offline_models']), 'at49':read(spec['at49']),
               'decisions':read(spec['decisions'])}
    if 'prior_cpu' in spec:
        prior_spec = spec['prior_cpu']
        prior_collections = [read(path) for path in prior_spec['collections']]
        prior_refs = [{'collection': index, 'utterance_id': request['id'], 'case_id': request['case_id']}
                      for index, collection in enumerate(prior_collections)
                      for request in collection['requests'] if 'case_id' in request]
        package['prior_cpu'] = {'build': read(prior_spec['build']),
                                'namespace_baseline': read(prior_spec['namespace_baseline']),
                                'offline_models': read(prior_spec['offline_models']),
                                'collections': prior_collections, 'golden_refs': prior_refs,
                                'executable_paths': prior_spec.get('executable_paths', {})}
    if 'idle_memory' in spec:
        package['idle_memory'] = read(spec['idle_memory'])
    if 'replay_pins' in spec:
        package['replay_pins'] = read(spec['replay_pins'])
        for item in spec.get('replays', []):
            refs = golden_refs if item['kind'] == 'golden' else benchmark_refs if item['kind'] == 'benchmark' else []
            matches = [ref for ref in refs if ref['collection'] == item['collection'] and ref['utterance_id'] == item['utterance_id']]
            if len(matches) != 1: raise ValueError('unmatched replay')
            matches[0]['eligibility_replay'] = read(item['observation'])
    package['digest'] = harness.record_digest(package)
    write_private(args.directory, args.output, package, limit=harness.MAX_EVIDENCE_BYTES)
    result = harness.verify_evidence(package)
    print(json.dumps({'reference_pass':result['reference_pass'], 'status':result['status']}, sort_keys=True))

def extract_golden(args):
    runs = []
    for path in args.collection:
        collection = read_private(path); harness._digest_checked(collection)
        requests, results = collection['requests'], collection['results']
        if len(requests) != len(results): raise ValueError('incomplete collection')
        for request, result in zip(requests, results):
            if request['id'] != result['utterance_id']: raise ValueError('result mismatch')
            if 'case_id' in request: runs.append({**result, 'case_id':request['case_id']})
    if not runs or len({row['case_id'] for row in runs}) != len(runs):
        raise ValueError('missing or duplicate golden observations')
    write_private(args.directory, args.output, runs)
    print('private golden observations extracted')

def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest='action', required=True)
    snap = sub.add_parser('snapshot')
    for role in ROLES: snap.add_argument('--'+role.replace('_','-'), required=True, type=pathlib.Path)
    snap.add_argument('--gpu-uuid', required=True); snap.add_argument('--attestation', required=True)
    snap.add_argument('--model-profile', choices=('cpu', 'cuda'), default='cpu')
    snap.add_argument('--directory', required=True, type=pathlib.Path); snap.add_argument('--output', required=True)
    bundle = sub.add_parser('assemble')
    bundle.add_argument('--plan', required=True, type=pathlib.Path); bundle.add_argument('--directory', required=True, type=pathlib.Path); bundle.add_argument('--output', required=True)
    extract = sub.add_parser('extract-golden')
    extract.add_argument('--collection', required=True, action='append', type=pathlib.Path)
    extract.add_argument('--directory', required=True, type=pathlib.Path); extract.add_argument('--output', required=True)
    args = parser.parse_args()
    if args.action == 'snapshot': snapshot(args)
    elif args.action == 'assemble': assemble(args)
    else: extract_golden(args)

if __name__ == '__main__':
    try: main()
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError):
        print('evidence assembly failed', file=sys.stderr); sys.exit(1)
