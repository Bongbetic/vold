#!/usr/bin/env python3
"""Offline collection primitives; collected records alone do not pass reference gates."""
import argparse
import json
import os
import pathlib
import sys
import harness


def main():
    parser = argparse.ArgumentParser()
    modes = parser.add_subparsers(dest='action', required=True)
    baseline = modes.add_parser('namespace-baseline')
    baseline.add_argument('--directory', required=True, type=pathlib.Path)
    baseline.add_argument('--output', required=True)
    materialize = modes.add_parser('materialize')
    materialize.add_argument('--corpus', required=True, type=pathlib.Path)
    materialize.add_argument('--directory', required=True, type=pathlib.Path)
    materialize.add_argument('--id', action='append', required=True)
    replay = modes.add_parser('eligibility-replay')
    for name in ('binary', 'home', 'pcm', 'pins', 'namespace-baseline', 'directory'):
        replay.add_argument('--' + name, required=True, type=pathlib.Path)
    replay.add_argument('--output', required=True)
    at49 = modes.add_parser('at49')
    for name in ('binary', 'home', 'runtime', 'worker', 'pcm', 'namespace-baseline', 'directory'):
        at49.add_argument('--' + name, required=True, type=pathlib.Path)
    at49.add_argument('--output', required=True)
    models = modes.add_parser('offline-models')
    for name in ('voldctl', 'home', 'artifacts', 'namespace-baseline', 'directory'):
        models.add_argument('--' + name, required=True, type=pathlib.Path)
    models.add_argument('--output', required=True)
    models.add_argument('--model-profile', choices=('cpu', 'cuda'), default='cpu')
    rule = modes.add_parser('rule-safety')
    for name in ('corpus', 'golden-runs', 'directory'):
        rule.add_argument('--' + name, required=True, type=pathlib.Path)
    rule.add_argument('--output', required=True)
    faults = modes.add_parser('stage-faults')
    faults.add_argument('--directory', required=True, type=pathlib.Path)
    faults.add_argument('--output', required=True)
    idle = modes.add_parser('idle-memory')
    for name in ('binary', 'home', 'runtime', 'asr', 'llama', 'pcm', 'build', 'namespace-baseline', 'directory'):
        idle.add_argument('--' + name, required=True, type=pathlib.Path)
    idle.add_argument('--profile', choices=('default', 'code', 'prompt', 'document'), required=True)
    idle.add_argument('--output', required=True)
    for action in ('stream', 'paced'):
        stream = modes.add_parser(action)
        for name in ('binary', 'home', 'runtime', 'asr', 'requests', 'directory'):
            stream.add_argument('--' + name, required=True, type=pathlib.Path)
        stream.add_argument('--namespace-baseline', required=True, type=pathlib.Path)
        stream.add_argument('--profile', choices=('default', 'code', 'prompt', 'document'), required=True)
        stream.add_argument('--output', required=True)
        stream.add_argument('--gpu-monitor', type=pathlib.Path)
        stream.add_argument('--gpu-uuid')
        stream.add_argument('--model-profile', choices=('cpu', 'cuda'), default='cpu')
        if action == 'paced':
            stream.add_argument('--dictionary', required=True, type=pathlib.Path)
    args = parser.parse_args()
    if args.action == 'namespace-baseline':
        directory = harness._private_directory(args.directory)
        if pathlib.PurePath(args.output).name != args.output or args.output in ('.', '..'):
            raise ValueError('invalid output name')
        fd = os.open(directory / args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, 'w') as stream:
            json.dump(harness.namespace_baseline(), stream, sort_keys=True)
            stream.write('\n')
        print('private namespace baseline written')
        return
    if args.action == 'materialize':
        corpus = json.loads(args.corpus.read_text())
        harness.materialize_audio(corpus, args.directory, args.id)
        print('fixture materialization complete')
        return
    directory = harness._private_directory(args.directory)
    if pathlib.PurePath(args.output).name != args.output or args.output in ('.', '..'):
        raise ValueError('invalid result name')
    if args.action == 'idle-memory':
        import assemble
        baseline = assemble.read_private(args.namespace_baseline)
        build = assemble.read_private(args.build)
        data = harness.collect_idle_memory(args.binary, args.home, args.runtime, args.asr, args.llama, args.pcm, args.profile, directory, baseline, build)
        assemble.write_private(directory, args.output, data)
        print('private stream idle memory observation written; reference gate not evaluated')
        return
    if args.action == 'eligibility-replay':
        pins = json.loads(args.pins.read_text())
        baseline = json.loads(args.namespace_baseline.read_text())
        data = harness.collect_replay(args.binary, args.home, args.pcm, directory, pins, 'reference', baseline)
        fd = os.open(directory / args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, 'w') as stream:
            json.dump(data, stream, sort_keys=True, separators=(',', ':'), allow_nan=False)
            stream.write('\n')
        print('private replay record written; reference gate not evaluated')
        return
    if args.action == 'at49':
        baseline = json.loads(args.namespace_baseline.read_text())
        data = harness.collect_at49(args.binary, args.home, args.runtime, args.worker, args.pcm, directory, baseline)
        fd = os.open(directory / args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, 'w') as stream:
            json.dump(data, stream, sort_keys=True, separators=(',', ':'), allow_nan=False); stream.write('\n')
        print('private AT-49 observation written; reference gate not evaluated')
        return
    if args.action == 'offline-models':
        baseline = json.loads(args.namespace_baseline.read_text())
        data = harness.collect_offline_models(args.voldctl, args.home, args.artifacts, baseline, args.model_profile)
        fd = os.open(directory / args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, 'w') as stream:
            json.dump(data, stream, sort_keys=True, separators=(',', ':'), allow_nan=False); stream.write('\n')
        print('offline model CLI observation written; reference gate not evaluated')
        return
    if args.action == 'rule-safety':
        corpus = json.loads(args.corpus.read_text()); golden = json.loads(args.golden_runs.read_text())
        rows, driver_sha256 = harness.collect_rule_runs(corpus, golden, directory, with_identity=True)
        data = {'kind': 'at33_stage', 'rows': rows, 'corpus_sha256': harness.file_digest(args.corpus),
                'source_sha256': harness.file_digest(pathlib.Path(__file__).parent / 'driver/src/main.rs'), 'binary_sha256': driver_sha256}
        data['digest'] = harness.record_digest(data)
        fd = os.open(directory / args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, 'w') as stream:
            json.dump(data, stream, sort_keys=True, separators=(',', ':'), allow_nan=False); stream.write('\n')
        print('private Rule-Cleaner observation written; reference gate not evaluated')
        return
    if args.action == 'stage-faults':
        results, driver_sha256 = harness.collect_fault_runs(with_identity=True)
        data = {'kind': 'stage_faults', 'results': results, 'binary_sha256': driver_sha256,
                'source_sha256': harness.file_digest(pathlib.Path(__file__).parent / 'driver/src/main.rs')}
        data['digest'] = harness.record_digest(data)
        fd = os.open(directory / args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, 'w') as stream:
            json.dump(data, stream, sort_keys=True, separators=(',', ':'), allow_nan=False); stream.write('\n')
        print('private stage fault observations written; reference gate not evaluated')
        return
    requests = json.loads(args.requests.read_text())
    baseline = json.loads(args.namespace_baseline.read_text())
    data = harness.collect_stream(args.binary, args.home, args.runtime, args.asr, args.profile, requests, directory, 'reference', baseline,
                                  runner=args.action, dictionary=getattr(args, 'dictionary', None),
                                  gpu_binary=args.gpu_monitor, gpu_uuid=args.gpu_uuid, model_profile=args.model_profile)
    data['digest'] = harness.record_digest(data)
    fd = os.open(directory / args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, 'w') as stream:
        json.dump(data, stream, sort_keys=True, separators=(',', ':'), allow_nan=False)
        stream.write('\n')
    print('private collection record written; reference gate not evaluated')

if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, TypeError, KeyError):
        print('collection failed', file=sys.stderr)
        sys.exit(1)
