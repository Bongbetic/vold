#!/usr/bin/env python3
"""Offline release bundle checks and regression adapter."""
import hashlib
import ctypes
import time
import io
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import signal
import tempfile
import importlib.util
import unittest
import xml.etree.ElementTree as ET
import tarfile

ROOT = Path(__file__).resolve().parents[2]
ENTRY = Path(__file__).resolve()
ASSETS = ('vold-1.3.3_1.x86_64.xbps', 'x86_64-repodata', 'SHA256SUMS')


def _archive(path):
    raw = subprocess.run(['zstd', '-q', '-d', '-c', str(path)], check=True,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120).stdout
    members = {}
    with tarfile.open(fileobj=io.BytesIO(raw), mode='r:') as archive:
        for member in archive:
            name = member.name.removeprefix('./')
            if (not member.isfile() or name in members or name.startswith('/')
                or str(Path(name)) != name or '..' in Path(name).parts
                or member.uid != 0 or member.gid != 0 or member.mode & ~0o777):
                raise ValueError('invalid archive member')
            members[name] = (member.mode, archive.extractfile(member).read())
    end = archive.offset
    if len(raw) < end + 1024 or any(raw[end:]):
        raise ValueError('invalid archive termination')
    return members


def _plist(data):
    root = ET.fromstring(data)
    for node in root.iter('dict'):
        children = list(node)
        keys = [children[i].text for i in range(0, len(children), 2)]
        if len(children) % 2 or any(children[i].tag != 'key' for i in range(0, len(children), 2)) or len(keys) != len(set(keys)):
            raise ValueError('invalid or duplicate plist keys')
    return plistlib.loads(data)


def verified_bundle_bytes(repo, stage):
    repo, stage = Path(repo), Path(stage)
    if {p.name for p in repo.iterdir()} != set(ASSETS) or any(not (repo / p).is_file() or (repo / p).is_symlink() for p in ASSETS):
        raise ValueError('unexpected release assets')
    contents = {n: (repo / n).read_bytes() for n in ASSETS}
    sums = ''.join(hashlib.sha256(contents[n]).hexdigest() + '  ' + n + '\n' for n in ASSETS[:2]).encode()
    if contents['SHA256SUMS'] != sums:
        raise ValueError('checksum mismatch')
    try:
        files = _archive(repo / ASSETS[0])
        index = _archive(repo / ASSETS[1])
        if any(files[name][0] != 0o644 for name in ('props.plist', 'files.plist')):
            raise ValueError('unexpected metadata permissions')
        props = _plist(files['props.plist'][1])
        manifest = _plist(files['files.plist'][1])
        meta = _plist(index['index.plist'][1])
        record = meta['vold']
        if set(index) != {'index.plist', 'index-meta.plist', 'stage.plist'} or any(mode != 0o644 for mode, _ in index.values()) or index['index-meta.plist'][1] or index['stage.plist'][1]:
            raise ValueError('unexpected index members')
        if set(record) != (set(props) - {'pkgname', 'version'}) | {'filename-sha256', 'filename-size'} or any(record.get(k) != v for k, v in props.items() if k not in ('pkgname', 'version')):
            raise ValueError('index metadata mismatch')
        if set(meta) != {'vold'} or props['pkgname'] != 'vold' or props['version'] != '1.3.3_1' or props['pkgver'] != 'vold-1.3.3_1' or props['architecture'] != 'x86_64' or record['pkgver'] != props['pkgver'] or record['architecture'] != 'x86_64' or record['filename-sha256'] != hashlib.sha256(contents[ASSETS[0]]).hexdigest() or record['filename-size'] != len(contents[ASSETS[0]]):
            raise ValueError('package metadata mismatch')
        expected = {}
        for path in stage.rglob('*'):
            if path.is_symlink():
                raise ValueError('unexpected symlink')
            if path.is_file():
                expected[path.relative_to(stage).as_posix()] = (path.stat().st_mode & 0o777, path.read_bytes())
        actual = {k: v for k, v in files.items() if k not in ('props.plist', 'files.plist')}
        if not expected or actual != expected:
            raise ValueError('package payload mismatch')
        if type(props['installed_size']) is not int or props['installed_size'] != sum(len(data) for _, data in expected.values()):
            raise ValueError('package installed size mismatch')
        if set(manifest) != {'files', 'dirs'}:
            raise ValueError('unexpected manifest entries')
        directories = set()
        for name in expected:
            parent = Path(name).parent
            while str(parent) != '.':
                directories.add('/' + parent.as_posix())
                parent = parent.parent
        if len(manifest['dirs']) != len(directories) or {entry['file'] for entry in manifest['dirs']} != directories:
            raise ValueError('package directory manifest mismatch')
        listed = {item['file'].lstrip('/'): (item['sha256'], item['size']) for item in manifest['files']}
        if len(listed) != len(manifest['files']) or listed != {name: (hashlib.sha256(data).hexdigest(), len(data)) for name, (_, data) in expected.items()}:
            raise ValueError('package manifest mismatch')
    except (KeyError, TypeError, ET.ParseError, plistlib.InvalidFileException, tarfile.TarError, subprocess.CalledProcessError) as exc:
        raise ValueError('invalid XBPS metadata') from exc
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode='w', format=tarfile.USTAR_FORMAT) as tar:
        for name in ASSETS:
            info = tarfile.TarInfo(name)
            info.size = len(contents[name]); info.mode = 0o644; info.mtime = 0
            tar.addfile(info, io.BytesIO(contents[name]))
    return output.getvalue()


def emit_regression(workspace, package):
    if not isinstance(workspace, dict) or set(workspace) != {'complete', 'cases'} or workspace['complete'] is not True or workspace['cases'] != {'adapter': 'pass', 'workspace': 'pass'} or not isinstance(package, dict) or not package or any(not isinstance(k, str) or not k or v != 'pass' for k, v in package.items()):
        raise ValueError('incomplete regression results')
    print(json.dumps({'complete': True, 'cases': {'adapter': 'pass', 'workspace': 'pass', 'package': 'pass'}}))


def _unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError('duplicate JSON key')
        result[key] = value
    return result


def _supervise(command, timeout):
    # Isolate subreaper state in this short-lived process, not the caller.
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.prctl(36, 1, 0, 0, 0) != 0:
        raise OSError(ctypes.get_errno(), 'cannot enable child subreaper')
    with tempfile.TemporaryFile(mode='w+t') as out, tempfile.TemporaryFile(mode='w+t') as err:
        proc = subprocess.Popen(command, stdout=out, stderr=err, start_new_session=True)
        deadline = time.monotonic() + timeout
        try:
            direct_status = None
            while True:
                if time.monotonic() >= deadline:
                    raise subprocess.TimeoutExpired(command, timeout)
                try:
                    pid, status = os.waitpid(-1, os.WNOHANG)
                except ChildProcessError:
                    if direct_status is None:
                        raise RuntimeError('direct command status missing')
                    break
                if pid == proc.pid:
                    direct_status = os.waitstatus_to_exitcode(status)
                    proc.returncode = direct_status
                if not pid:
                    time.sleep(min(0.01, max(0, deadline - time.monotonic())))
        except subprocess.TimeoutExpired:
            deadline = time.monotonic() + 2
            while time.monotonic() < deadline:
                children = Path('/proc/self/task', str(os.getpid()), 'children').read_text().split()
                for child in children:
                    try:
                        os.kill(int(child), signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                while True:
                    try:
                        pid, _ = os.waitpid(-1, os.WNOHANG)
                    except ChildProcessError:
                        pid = 0
                        break
                    if not pid:
                        break
                if not Path('/proc/self/task', str(os.getpid()), 'children').read_text().strip():
                    print(json.dumps({'timeout': True}))
                    return
                time.sleep(0.01)
            raise RuntimeError('timed out cleaning owned processes')
        out.seek(0); err.seek(0)
        print(json.dumps({'returncode': proc.returncode, 'stdout': out.read(), 'stderr': err.read()}))


def _run(command, **kwargs):
    timeout = kwargs.pop('timeout')
    result = subprocess.run([sys.executable, str(ENTRY), '--supervise', json.dumps(command), str(timeout)],
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, **kwargs)
    if result.returncode:
        raise ValueError('release supervisor failed')
    response = json.loads(result.stdout)
    if response.get('timeout'):
        raise subprocess.TimeoutExpired(command, timeout)
    if response['returncode']:
        raise ValueError('release subprocess failed')
    return subprocess.CompletedProcess(command, response['returncode'], response['stdout'], response['stderr'])


def run_regression(runner=_run):
    result = runner([sys.executable, str(ROOT / 'acceptance/recovery/check.py'), 'regression'], timeout=1600)
    workspace = json.loads(result.stdout, object_pairs_hook=_unique)
    recovery = ROOT / 'acceptance/recovery'
    sys.path.insert(0, str(recovery))
    import check
    files = sorted((ROOT / 'acceptance/release').glob('test_*.py'))
    if {path.name for path in files} != {'test_package.py', 'test_verifier.py'} or len(files) != 2:
        raise ValueError('required release suites missing or unexpected')
    sys.path.insert(0, str(ROOT / 'acceptance/release'))
    expected = set()
    for i, path in enumerate(files):
        spec = importlib.util.spec_from_file_location('selected_' + str(i), path)
        mod = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = mod
        spec.loader.exec_module(mod)
        def walk(suite):
            for item in suite:
                if isinstance(item, unittest.TestSuite):
                    yield from walk(item)
                else:
                    yield item.id()
        suite = unittest.defaultTestLoader.loadTestsFromModule(mod)
        cases = list(walk(suite))
        if not cases or len(cases) != len(set(cases)) or expected.intersection(cases):
            raise ValueError('empty or duplicate release suite')
        expected.update(cases)
    package = check.run_python([str(path) for path in files])
    if not expected or set(package) != expected:
        raise ValueError('package suite incomplete')
    emit_regression(workspace, package)


def build():
    with tempfile.TemporaryDirectory(prefix='vold-release-', dir='/media/Toto/Documents/bongbetic/vold/target/recovery/tmp') as tmp:
        base = Path(tmp)
        repo, stage, target = base / 'repo', base / 'stage', base / 'target'
        repo.mkdir(); stage.mkdir(); target.mkdir()
        env = os.environ.copy()
        env.pop('CARGO_BUILD_BUILD_DIR', None)
        env.update({'OUT_DIR': str(repo), 'STAGE_DIR': str(stage), 'KEEP_STAGE': '1',
                    'CARGO_TARGET_DIR': str(target), 'SOURCE_DATE_EPOCH': '0',
                    'CARGO_NET_OFFLINE': 'true', 'CARGO_INCREMENTAL': '0',
                    'RUSTFLAGS': ' '.join('--remap-path-prefix=' + p + '=' + q for p, q in
                                          ((str(ROOT), '/src'), (str(target), '/target'),
                                           (env['CARGO_HOME'], '/cargo')))})
        _run([str(ROOT / 'packaging/void/build-xbps.sh')], env=env, timeout=1700)
        sources = {
            'usr/bin/vold': target / 'release/vold',
            'usr/bin/voldctl': target / 'release/voldctl',
            'usr/bin/vold-asr': target / 'release/vold-asr',
            'usr/bin/vold-capture-helper': target / 'release/vold-capture-helper',
            'usr/bin/vold-dashboard': ROOT / 'packaging/void/vold-dashboard',
            'usr/bin/vold-session': ROOT / 'packaging/void/vold-session',
            'usr/lib/udev/rules.d/99-vold-input.rules': ROOT / 'packaging/void/udev/99-vold-input.rules',
            'usr/share/vold/config/reference.toml': ROOT / 'config/reference.toml',
            'usr/share/vold/models/reference-models.toml': ROOT / 'models/reference-models.toml',
            'usr/share/vold/models/qwen-cuda-overlay.toml': ROOT / 'models/qwen-cuda-overlay.toml',
            'usr/share/vold/sv/vold/run': ROOT / 'packaging/void/sv/vold/run',
            'usr/share/vold/sv/vold/log/run': ROOT / 'packaging/void/sv/vold/log/run',
            'usr/share/vold/keyd/default.conf': ROOT / 'packaging/void/keyd/default.conf',
            'usr/share/vold/niri/vold.kdl': ROOT / 'packaging/void/niri/vold.kdl',
            'usr/share/icons/hicolor/scalable/apps/vold.svg': ROOT / 'assets/vold-symbol.svg',
            'usr/share/icons/hicolor/512x512/apps/vold.png': ROOT / 'assets/vold-symbol-512.png',
            'usr/share/doc/vold/README.md': ROOT / 'packaging/void/README.md',
        }
        for name in ('plugin.json', 'StatusSpec.js', 'EventReducer.js', 'VoldStatusBar.qml',
                     'VoldBarWidget.qml', 'VoldDashboardContent.qml', 'VoldDashboard.qml',
                     'VoldDashCard.qml', 'VoldLauncher.qml', 'VoldSettings.qml', 'shell.qml',
                     'dashboard-shell.qml', 'tray-shell.qml', 'README.md',
                     'assets/vold-symbol.svg', 'assets/wordmark-dark.png'):
            sources['usr/share/vold/ui/VoldStatusBar/' + name] = ROOT / 'ui/VoldStatusBar' / name
        actual = {p.relative_to(stage).as_posix() for p in stage.rglob('*') if p.is_file() or p.is_symlink()}
        if actual != set(sources):
            raise ValueError('unexpected staging inventory')
        executable = {'usr/bin/' + n for n in ('vold', 'voldctl', 'vold-asr', 'vold-capture-helper', 'vold-dashboard', 'vold-session')} | {'usr/share/vold/sv/vold/run', 'usr/share/vold/sv/vold/log/run'}
        for name, source in sources.items():
            path = stage / name
            if path.is_symlink() or path.stat().st_mode & 0o777 != (0o755 if name in executable else 0o644) or path.read_bytes() != source.read_bytes():
                raise ValueError('staging contents or mode mismatch')
        props = _plist(_archive(repo / ASSETS[0])['props.plist'][1])
        if set(props.get('run_depends', [])) != {'sqlite>=3.40_1', 'libpipewire>=1.0_1', 'zlib>=1.2_1', 'libgcc>=10_1', 'glibc>=2.36_1', 'wtype>=0.4_1', 'xdotool>=3.0_1'} or set(props.get('shlib-requires', [])) != {'libsqlite3.so.0', 'libpipewire-0.3.so.0', 'libz.so.1', 'libgcc_s.so.1', 'libm.so.6', 'libc.so.6'}:
            raise ValueError('unexpected package dependencies')
        bundle = verified_bundle_bytes(repo, stage)
        dist = ROOT / 'dist'
        dist.mkdir(exist_ok=True)
        destination = dist / 'vold-1.3.3-x86_64.tar'
        if destination.exists():
            raise ValueError('release output already exists')
        destination.write_bytes(bundle)


if __name__ == '__main__':
    if len(sys.argv) == 4 and sys.argv[1] == '--supervise':
        _supervise(json.loads(sys.argv[2]), float(sys.argv[3]))
    elif len(sys.argv) == 2 and sys.argv[1] == 'regression':
        run_regression()
    elif len(sys.argv) == 2 and sys.argv[1] == 'build':
        build()
    else:
        raise SystemExit('usage: package.py {build|regression}')
