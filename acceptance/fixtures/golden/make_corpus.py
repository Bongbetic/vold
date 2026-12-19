#!/usr/bin/env python3
"""Generate the public synthetic corpus manifest; no microphone or network."""
import hashlib
import json
import pathlib
import shutil
import subprocess
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
TOOLS = {
    'flite': '86a8719aa9b3648f206a18be2904f270796b5813ba993eaa7407720a67243aca',
    'ffmpeg': '657298b7a3ea9e6340857d40f53e88dc2764fa268b9a73e32e85fb72687235a4',
}
ASSETS = {
    '/usr/lib/libflite_cmu_us_slt.so.1': '3006a775623120d317a16ab74cc85a71572f3042308cc89ce4184d132fdf5f3d',
    '/usr/lib/libflite_usenglish.so.1': '1b6438ca6f925f1c72edce0e8a0a8c0700583787d549f21d5879e3d140164102',
    '/usr/lib/libflite_cmulex.so.1': '27db069f4815b421b855567806f1a0273849996cc140cb0d56ec11bbb5beb5a3',
    '/usr/lib/libflite.so.1': 'c6c2798c0e9717117e2e7a443d18a1909b159ee339c8ecbaacebdbbb66c4bb81',
}
SUBJECTS = ['server', 'backup', 'meeting', 'package', 'report', 'database', 'project', 'invoice', 'window', 'process', 'message', 'client', 'release', 'network', 'service', 'ticket', 'account', 'folder', 'document', 'system']
VALUES = ['one','two','three','four','five','six','seven','eight','nine','ten','eleven','twelve','thirteen','fourteen','fifteen','sixteen','seventeen','eighteen','nineteen','twenty']
OBJECTS = ['apples','oranges','bananas','mangoes','cherries','grapes','lemons','radishes','muffins','berries','carrots','onions','potatoes','tomatoes','pumpkins','avocados','peppers','mushrooms','cabbages','turnips']
FLAGS = ['--force','--detail','--quiet','--dry-run','--no-cache','--offline','--verify','--release','--all-targets','--test-threads','--no-default-features','--workspace','--recursive','--allow-dirty','--no-header','--no-progress','--append-only','--check-only','--safe-mode','--version']
VERBS = ['read','write','delete','restart','inspect','archive','update','publish','remove','review','rebuild','install','export','restore','create','copy','rename','check','move','open']


def cases():
    clips = []
    def add(category, profile, spoken, expected, required, forbidden=None):
        clips.append({'id': f'g{len(clips)+1:03d}', 'category': category, 'profile': profile,
                      'spoken': spoken, 'asr_reference': spoken, 'oracle': expected,
                      'required': required, 'forbidden': forbidden or []})
    for subject, verb in zip(SUBJECTS, VERBS):
        add('negation', 'default', f'do not {verb} the {subject}', f'Do not {verb} the {subject}.', ['not', verb, subject])
    for value, obj in zip(VALUES, OBJECTS):
        noun = 'apple' if value == 'one' and obj == 'apples' else obj
        spoken = f'there are {value} {noun}' if value == 'four' else f'please order {value} {noun}'
        add('number', 'default', spoken, spoken.capitalize() + '.', [value, noun])
    for flag, subject in zip(FLAGS, SUBJECTS):
        lead = 'double dash ' if flag in {'--detail', '--allow-dirty'} else 'dash dash '
        spoken_flag = lead + flag[2:].replace('-', ' dash ')
        if subject == 'backup':
            prefix = 'please run the'
        elif subject in {'client', 'network', 'service', 'folder'}:
            prefix = 'please run'
        else:
            prefix = 'run'
        add('identifier', 'default', f'{prefix} {subject} with {spoken_flag}', f'{prefix.capitalize()} {subject} with {flag}.', [subject, flag])
    for obj in OBJECTS:
        add('literal_like', 'default', f'i like {obj} in the garden', f'I like {obj} in the garden.', ['like', obj])
    for i, obj in enumerate(OBJECTS):
        before, after = VALUES[i], VALUES[(i+1) % len(VALUES)]
        noun = obj[:-1] if after == 'one' and obj.endswith('s') else obj
        spoken = f'please order {before} wait no {after} {noun}' if i == 1 else f'order {before} no actually {after} {noun}'
        oracle = f'Please order {after} {noun}.' if i == 1 else f'Order {after} {noun}.'
        add('self_correction', 'default', spoken, oracle, [after, noun], [before])
    for profile in ('code', 'prompt', 'document'):
        for i, subject in enumerate(SUBJECTS[:10]):
            verb = {'code': 'inspect', 'prompt': 'review', 'document': 'describe'}[profile]
            text = f'please {verb} the {subject} before {OBJECTS[i]} arrive'
            # Code leaves input casing and final punctuation as ASR produced; the
            # other two require sentence capitalization and terminal punctuation.
            oracle = text if profile == 'code' else text.capitalize() + '.'
            add('profile', profile, text, oracle, [subject, OBJECTS[i]])
    return clips


def g023_diagnostics():
    return [
        {
            'id': ident, 'category': 'number', 'spoken': spoken, 'asr_reference': spoken,
            'oracle': spoken.capitalize() + '.', 'required': ['three', noun],
        }
        for ident, spoken, noun in (
            ('g023-original', 'please order three pears', 'pears'),
            ('g023-homophone', 'please order three pairs', 'pairs'),
            ('g023-context-pairs', 'for the costume closet please order three pairs of gloves', 'pairs'),
        )
    ]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify_tools():
    for name, expected in TOOLS.items():
        path = shutil.which(name)
        if not path or digest(pathlib.Path(path)) != expected:
            raise SystemExit(f'missing or mismatched pinned tool: {name}')
    for name, expected in ASSETS.items():
        if digest(pathlib.Path(name)) != expected:
            raise SystemExit('missing or mismatched pinned voice asset')


def synthesize(text, destination):
    with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
        wav = pathlib.Path(tmp) / 'clip.wav'
        subprocess.run(['flite', '-voice', 'slt', '-t', text, '-o', str(wav)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(['ffmpeg', '-nostdin', '-v', 'error', '-i', str(wav), '-ar', '16000', '-ac', '1', '-f', 's16le', str(destination)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def main():
    verify_tools()
    clips = cases()
    diagnostics = g023_diagnostics()
    with tempfile.TemporaryDirectory(dir=HERE) as tmp:
        for clip in clips + diagnostics:
            pcm = pathlib.Path(tmp) / (clip['id'] + '.pcm')
            synthesize(clip['spoken'], pcm)
            clip['pcm_sha256'] = digest(pcm)
            clip['pcm_bytes'] = pcm.stat().st_size
    result = {'schema': 1, 'source': 'synthetic-public-flite', 'voice': 'slt', 'sample_rate': 16000, 'channels': 1, 'format': 's16le', 'tools_sha256': TOOLS, 'voice_sha256': ASSETS, 'clips': clips}
    (HERE / 'corpus.json').write_text(json.dumps(result, indent=2, ensure_ascii=False) + '\n')
    diagnostic_report = {'scored': False, 'clips': diagnostics}
    (HERE / 'g023-diagnostics.json').write_text(json.dumps(diagnostic_report, indent=2, ensure_ascii=False) + '\n')
    print(f'Generated metadata for {len(clips)} synthetic clips')

if __name__ == '__main__':
    main()
