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
    for action in ('stream', 'paced'):
        stream = modes.add_parser(action)
        for name in ('binary', 'home', 'runtime', 'asr', 'requests', 'directory'):
            stream.add_argument('--' + name, required=True, type=pathlib.Path)
        stream.add_argument('--namespace-baseline', required=True, type=pathlib.Path)
        stream.add_argument('--profile', choices=('default', 'code', 'prompt', 'document'), required=True)
        stream.add_argument('--output', required=True)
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
    requests = json.loads(args.requests.read_text())
    baseline = json.loads(args.namespace_baseline.read_text())
    data = harness.collect_stream(args.binary, args.home, args.runtime, args.asr, args.profile, requests, directory, 'reference', baseline,
                                  runner=args.action, dictionary=getattr(args, 'dictionary', None))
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
