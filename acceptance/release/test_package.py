"""Release contracts, using a small genuine XBPS repository fixture."""
import hashlib
import importlib.util
import io
import json
import os
import plistlib
import sys
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest
from contextlib import redirect_stdout
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
ENTRY = ROOT / 'acceptance/release/package.py'
ASSETS = ('vold-1.3.3_1.x86_64.xbps', 'x86_64-repodata', 'SHA256SUMS')


def module(test):
    test.assertTrue(ENTRY.is_file(), 'release adapter and builder are missing')
    spec = importlib.util.spec_from_file_location('release_package', ENTRY)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


class ReleaseAcceptance(unittest.TestCase):
    def test_ac1_release_metadata_and_documents(self):
        template = (ROOT / 'packaging/void/xbps/template').read_text()
        self.assertIn('\nversion=1.3.3\n', '\n' + template)
        self.assertIn('\nrevision=1\n', '\n' + template)
        notes = ROOT / 'docs/releases/v1.3.3.md'
        self.assertTrue(notes.is_file(), 'release notes missing')
        text = notes.read_text().lower()
        for term in ('opt-in', 'undo', 'backup', 'upgrade', *ASSETS):
            self.assertIn(term.lower(), text)

    def test_ac1_all_app_surfaces_and_model_links(self):
        readme = (ROOT / 'README.md').read_text()
        for asset in ASSETS:
            self.assertIn('https://github.com/Bongbetic/vold/releases/download/v1.3.3/' + asset, readme)
        for asset in ('MODELS-SHA256SUMS', 'vold-models-asr-vad-v1.0.0.tar.zst',
                      'vold-models-llm-cuda-v1.0.0.tar.zst',
                      'vold-runtime-ort-cuda12-v1.0.0.tar.zst',
                      'vold-runtime-cudnn9-v1.0.0.tar.zst'):
            self.assertIn('https://github.com/Bongbetic/vold/releases/download/v1.0.0/' + asset, readme)
        setup = (ROOT / 'scripts/setup-vold.sh').read_text()
        self.assertNotIn('Install wtype now', setup)
        self.assertNotIn('Install xdotool now', setup)
        self.assertIn('sudo xbps-install -R "$APP_CACHE_DIR" -y "vold-${VOLD_PKGVER}"', setup)
        self.assertIn('VOLD_VERSION="1.3.3"', setup)
        self.assertIn('VOLD_PKGVER="1.3.3_1"', setup)
        self.assertIn('MODELS_BASE_URL="https://github.com/Bongbetic/vold/releases/download/v1.0.0"', setup)
        self.assertEqual(json.loads((ROOT / 'ui/VoldStatusBar/plugin.json').read_text())['version'], '1.3.3')
        self.assertIn('V.O.L.D. v1.3.3', (ROOT / 'ui/VoldStatusBar/VoldDashboardContent.qml').read_text())
        self.assertIn('1.3.3_1', (ROOT / 'packaging/void/build-xbps.sh').read_text())
        packaging = (ROOT / 'packaging/void/README.md').read_text()
        for term in ('1.3.3', '1.3.3_1', 'backup', 'upgrade'):
            self.assertIn(term, packaging.lower())

    def test_check_only_without_editor_or_paste_tools(self):
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as tmp:
            home = Path(tmp)
            for cmd in ('curl', 'tar', 'zstd', 'sha256sum', 'xbps-install',
                        'xbps-query', 'df', 'awk'):
                (home / cmd).symlink_to('/usr/bin/' + cmd)
            before = set(home.iterdir())
            run = subprocess.run(['/bin/bash', ROOT / 'scripts/setup-vold.sh', '--check-only'],
                                 cwd=tmp, env={'HOME': tmp, 'PATH': tmp}, timeout=5,
                                 capture_output=True, text=True, check=True)
            for helper in ('wtype', 'xdotool'):
                self.assertIn(f'XBPS will install {helper}', run.stdout)
            self.assertIn('No GTK editor', run.stdout)
            self.assertIn('all basic tools are ready', run.stdout)
            self.assertEqual(before, set(home.iterdir()))

    def fixture(self, root):
        stage = root / 'stage'
        repo = root / 'repo'
        (stage / 'usr/bin').mkdir(parents=True)
        repo.mkdir()
        binary = stage / 'usr/bin/vold'
        binary.write_bytes(b'fixture binary\n')
        binary.chmod(0o755)
        subprocess.run(['xbps-create', '-A', 'x86_64', '-n', 'vold-1.3.3_1',
                        '-s', 'fixture', str(stage)], cwd=repo, check=True,
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        subprocess.run(['xbps-rindex', '-a', str(repo / ASSETS[0])], check=True,
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        (repo / ASSETS[2]).write_text(''.join(
            hashlib.sha256((repo / name).read_bytes()).hexdigest() + '  ' + name + '\n'
            for name in ASSETS[:2]))
        return stage, repo

    def test_ac2_real_fixture_repeatable_and_exact(self):
        pkg = module(self)
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as tmp:
            stage, repo = self.fixture(Path(tmp))
            first = pkg.verified_bundle_bytes(repo, stage)
            second = pkg.verified_bundle_bytes(repo, stage)
            self.assertEqual(first, second)
            with tarfile.open(fileobj=io.BytesIO(first)) as tar:
                self.assertEqual(set(tar.getnames()), set(ASSETS))
                for name in ASSETS:
                    self.assertEqual(tar.extractfile(name).read(), (repo / name).read_bytes())

    def test_ac2_rejects_corruption_missing_and_extra(self):
        pkg = module(self)
        for damage in ('package', 'index', 'missing', 'extra', 'payload'):
            with self.subTest(damage=damage), tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as tmp:
                stage, repo = self.fixture(Path(tmp))
                if damage in ('package', 'index'):
                    target = repo / ASSETS[0 if damage == 'package' else 1]
                    target.write_bytes(target.read_bytes() + b'corrupt')
                elif damage == 'missing':
                    (repo / ASSETS[1]).unlink()
                elif damage == 'extra':
                    (repo / 'private-data').write_bytes(b'extra')
                else:
                    (stage / 'usr/bin/vold').write_bytes(b'wrong')
                with self.assertRaises((ValueError, OSError)):
                    pkg.verified_bundle_bytes(repo, stage)

    def test_ac2_rejects_stale_index_and_payload_inventory(self):
        pkg = module(self)
        for damage in ('permissions', 'extra_payload', 'stale_index', 'bad_index'):
            with self.subTest(damage=damage), tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as tmp:
                stage, repo = self.fixture(Path(tmp))
                if damage == 'permissions':
                    (stage / 'usr/bin/vold').chmod(0o644)
                elif damage == 'extra_payload':
                    (stage / 'usr/bin/unlisted').write_bytes(b'extra')
                    (repo / ASSETS[0]).unlink()
                    subprocess.run(['xbps-create', '-A', 'x86_64', '-n', 'vold-1.3.3_1',
                                    '-s', 'fixture', str(stage)], cwd=repo, check=True,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                    (stage / 'usr/bin/unlisted').unlink()
                elif damage == 'stale_index':
                    (repo / ASSETS[0]).write_bytes((repo / ASSETS[0]).read_bytes() + b'changed')
                else:
                    (repo / ASSETS[1]).write_bytes(b'invalid index')
                (repo / ASSETS[2]).write_text(''.join(
                    hashlib.sha256((repo / name).read_bytes()).hexdigest() + '  ' + name + '\n'
                    for name in ASSETS[:2]))
                with self.assertRaises((ValueError, OSError)):
                    pkg.verified_bundle_bytes(repo, stage)

    def test_ac3_exact_results_and_fail_closed(self):
        pkg = module(self)
        good_workspace = {'complete': True, 'cases': {'adapter': 'pass', 'workspace': 'pass'}}
        good_package = {'one': 'pass'}
        expected = {'complete': True, 'cases': {'adapter': 'pass', 'workspace': 'pass', 'package': 'pass'}}
        out = io.StringIO()
        with redirect_stdout(out):
            pkg.emit_regression(good_workspace, good_package)
        self.assertEqual(json.loads(out.getvalue()), expected)
        for workspace, package in [({}, good_package),
                ({'complete': False, 'cases': good_workspace['cases']}, good_package),
                ({'complete': True, 'cases': {'adapter': 'pass'}}, good_package),
                ({'complete': True, 'cases': {'adapter': 'pass', 'workspace': 'skip'}}, good_package),
                ({'complete': True, 'cases': {'adapter': 'pass', 'workspace': 'pass', 'extra': 'pass'}}, good_package),
                (good_workspace, {}), (good_workspace, {'one': 'fail'}),
                (good_workspace, {'one': 'skip'})]:
            with self.subTest(workspace=workspace, package=package):
                out = io.StringIO()
                with redirect_stdout(out), self.assertRaises((ValueError, TypeError)):
                    pkg.emit_regression(workspace, package)
                self.assertEqual(out.getvalue(), '')

    def test_ac3_timeout_propagates_without_success_output(self):
        pkg = module(self)
        def timeout(*args, **kwargs):
            raise subprocess.TimeoutExpired('fixture', 1)
        out = io.StringIO()
        with redirect_stdout(out), self.assertRaises(subprocess.TimeoutExpired):
            pkg.run_regression(runner=timeout)
        self.assertEqual(out.getvalue(), '')

    def test_ac1_app_assets_use_versioned_cache(self):
        script = (ROOT / 'scripts/setup-vold.sh').read_text()
        self.assertTrue('APP_CACHE_DIR="${CACHE_DIR}/app/${VOLD_PKGVER}"' in script, "app cache must be version-specific")
        app_step = script.split('# Step 2/6', 1)[1].split('# Step 3/6', 1)[0]
        self.assertIn('mkdir -p "$APP_CACHE_DIR"', app_step)
        self.assertIn('-o "${APP_CACHE_DIR}/${f}"', app_step)
        self.assertIn('cd "$APP_CACHE_DIR"', app_step)
        self.assertIn('-R "$APP_CACHE_DIR"', app_step)
        self.assertNotIn('$CACHE_DIR/app', app_step)

    def test_ac2_rejects_reindexed_wrong_installed_size(self):
        pkg = module(self)
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as tmp:
            stage, repo = self.fixture(Path(tmp))
            archive = repo / ASSETS[0]
            raw = subprocess.run(['zstd', '-q', '-d', '-c', str(archive)], check=True,
                                 stdout=subprocess.PIPE).stdout
            rebuilt = io.BytesIO()
            with tarfile.open(fileobj=io.BytesIO(raw), mode='r:') as original, \
                 tarfile.open(fileobj=rebuilt, mode='w') as replacement:
                for item in original:
                    data = original.extractfile(item).read()
                    if item.name.removeprefix('./') == 'props.plist':
                        props = plistlib.loads(data)
                        self.assertEqual(props['installed_size'], len((stage / 'usr/bin/vold').read_bytes()))
                        props['installed_size'] = 99
                        data = plistlib.dumps(props, sort_keys=True)
                        item.size = len(data)
                    replacement.addfile(item, io.BytesIO(data))
            compressed = subprocess.run(['zstd', '-q', '-c'], input=rebuilt.getvalue(),
                                        stdout=subprocess.PIPE, check=True).stdout
            archive.write_bytes(compressed)
            (repo / ASSETS[1]).unlink()
            subprocess.run(['xbps-rindex', '-a', str(archive)], check=True,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            (repo / ASSETS[2]).write_text(''.join(
                hashlib.sha256((repo / name).read_bytes()).hexdigest() + '  ' + name + '\n'
                for name in ASSETS[:2]))
            with self.assertRaises(ValueError):
                pkg.verified_bundle_bytes(repo, stage)

    def test_ac3_missing_required_suite_is_rejected(self):
        pkg = module(self)
        sys.path.insert(0, str(ROOT / 'acceptance/recovery'))
        import check
        valid = json.dumps({'complete': True, 'cases': {'adapter': 'pass', 'workspace': 'pass'}})
        def runner(*args, **kwargs):
            return subprocess.CompletedProcess(args, 0, valid)
        def results(files):
            def walk(suite):
                for item in suite:
                    if isinstance(item, unittest.TestSuite):
                        yield from walk(item)
                    else:
                        yield item.id()
            return {name: 'pass' for i in range(len(files))
                    for name in walk(unittest.defaultTestLoader.loadTestsFromModule(sys.modules['selected_' + str(i)]))}
        original_glob = Path.glob
        def glob_without(missing):
            def filtered(path, pattern):
                found = original_glob(path, pattern)
                if path == ROOT / 'acceptance/release' and pattern == 'test_*.py':
                    return (item for item in found if item.name != missing)
                return found
            return filtered
        for missing in ('test_package.py', 'test_verifier.py'):
            with self.subTest(missing=missing), mock.patch.object(Path, 'glob', glob_without(missing)), \
                 mock.patch.object(check, 'run_python', side_effect=results):
                out = io.StringIO()
                with redirect_stdout(out), self.assertRaises(ValueError):
                    pkg.run_regression(runner=runner)
                self.assertEqual(out.getvalue(), '')

    def test_ac4_rejects_trailing_archives_and_accepts_padding(self):
        pkg = module(self)
        for target in ASSETS[:2]:
            with self.subTest(target=target), tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as tmp:
                stage, repo = self.fixture(Path(tmp))
                path = repo / target
                raw = subprocess.run(['zstd', '-q', '-d', '-c', str(path)], check=True, stdout=subprocess.PIPE).stdout
                def write_raw(data):
                    path.write_bytes(subprocess.run(['zstd', '-q', '-c'], input=data, check=True, stdout=subprocess.PIPE).stdout)
                    if target == ASSETS[0]:
                        (repo / ASSETS[1]).unlink()
                        subprocess.run(['xbps-rindex', '-a', str(path)], check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                    (repo / ASSETS[2]).write_text(''.join(hashlib.sha256((repo / name).read_bytes()).hexdigest() + '  ' + name + '\n' for name in ASSETS[:2]))
                write_raw(raw + bytes(1024))
                pkg.verified_bundle_bytes(repo, stage)
                extra = io.BytesIO()
                with tarfile.open(fileobj=extra, mode='w') as tar:
                    info = tarfile.TarInfo('hidden'); info.size = 1
                    tar.addfile(info, io.BytesIO(b'x'))
                with tarfile.open(fileobj=io.BytesIO(raw), mode='r:') as parsed:
                    list(parsed)
                    end = parsed.offset
                write_raw(raw[:end] + bytes(512))
                with self.assertRaises(ValueError):
                    pkg.verified_bundle_bytes(repo, stage)
                write_raw(raw + extra.getvalue())
                with self.assertRaises(ValueError):
                    pkg.verified_bundle_bytes(repo, stage)

    def test_ac5_timeout_reaps_owned_nested_sessions(self):
        import time
        pkg = module(self)
        for inherited in (False, True, "early_exit"):
            with self.subTest(inherited=inherited), tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as tmp:
                marker = Path(tmp) / 'pid'
                child = ("import os,time; open(%r,'w').write(str(os.getpid())); "
                         "time.sleep(3)" % str(marker))
                outer = ("import sys; sys.path.insert(0,%r); import check; "
                         "check.gate_command([sys.executable,'-c',%r], timeout=20)" %
                         (str(ROOT / 'acceptance/recovery'), child))
                if inherited == "early_exit":
                    outer = ("import subprocess,sys,time; subprocess.Popen([sys.executable,'-c',%r], start_new_session=True); "
                             "time.sleep(0.3)" % child)
                elif inherited:
                    outer = ("import subprocess,sys; subprocess.Popen([sys.executable,'-c',%r], start_new_session=True); "
                             "import time; time.sleep(30)" % outer)
                unrelated = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'], start_new_session=True)
                try:
                    started = time.monotonic()
                    with self.assertRaises(subprocess.TimeoutExpired):
                        pkg._run([sys.executable, '-c', outer], timeout=1)
                    self.assertLess(time.monotonic() - started, 2.5, 'cleanup exceeded deadline')
                    self.assertTrue(marker.exists(), 'fixture child did not start')
                    pid = int(marker.read_text())
                    self.assertFalse(Path('/proc', str(pid)).exists(), 'owned child remains after timeout')
                    self.assertIsNone(unrelated.poll())
                finally:
                    unrelated.kill(); unrelated.wait(timeout=2)

    def test_ac6_reaps_adopted_child_before_command_exits(self):
        pkg = module(self)
        with tempfile.TemporaryDirectory(dir=os.environ['TMPDIR']) as tmp:
            marker = str(Path(tmp) / 'pid')
            child = "import os,time; open(%r,'w').write(str(os.getpid())); time.sleep(0.2)" % marker
            intermediate = "import subprocess,sys; subprocess.Popen([sys.executable,'-c',%r])" % child
            command = ("import pathlib,subprocess,sys,time; "
                       "subprocess.run([sys.executable,'-c',%r],check=True); "
                       "time.sleep(1); p=pathlib.Path(%r); "
                       "print('reaped' if not pathlib.Path('/proc',p.read_text()).exists() else 'present')" %
                       (intermediate, marker))
            result = pkg._run([sys.executable, '-c', command], timeout=5)
            self.assertEqual(result.stdout.strip(), 'reaped')

    def test_ac6_recovery_timeout_cases_under_supervisor(self):
        pkg = module(self)
        script = '''import sys, unittest
sys.path.insert(0, %r)
from test_check import CheckTests
names = ["test_python_timeout_stops_only_the_selected_process_group",
         "test_stalled_rust_selection_stops_cargo_and_test_child"]
suite = unittest.TestSuite(CheckTests(name) for name in names)
result = unittest.TextTestRunner(stream=sys.stdout, verbosity=2).run(suite)
print("RESULT", result.testsRun, len(result.skipped), len(result.failures), len(result.errors))
''' % str(ROOT / 'acceptance/recovery')
        result = pkg._run([sys.executable, '-c', script], timeout=120)
        self.assertIn('RESULT 2 0 0 0', result.stdout)
        self.assertIn('test_python_timeout_stops_only_the_selected_process_group', result.stdout)
        self.assertIn('test_stalled_rust_selection_stops_cargo_and_test_child', result.stdout)

    def test_ac6_direct_status_and_delayed_descendant_output(self):
        pkg = module(self)
        child = "import time; time.sleep(0.2); print('delayed', flush=True)"
        spawn = "import subprocess,sys; subprocess.Popen([sys.executable,'-c',%r]); " % child
        with self.assertRaises(ValueError):
            pkg._run([sys.executable, '-c', spawn + 'sys.exit(7)'], timeout=5)
        result = pkg._run([sys.executable, '-c', spawn + "print('direct', flush=True)"], timeout=5)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout.splitlines(), ['direct', 'delayed'])
