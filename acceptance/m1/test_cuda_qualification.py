"""Controlled evidence tests; no CUDA, private observations, or model inference."""
import copy
import json
import hashlib
import tempfile
import pathlib
import unittest
import harness
import assemble

ROOT = pathlib.Path(__file__).resolve().parents[2]

class EvidenceSizeTests(unittest.TestCase):
    def test_final_reader_and_writer_enforce_small_boundary(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp); root.chmod(0o700)
            path = root / 'package.json'
            assemble.write_private(root, path.name, {'v': 'abc'}, limit=12)
            self.assertEqual(harness.read_bounded_evidence(path, limit=12), {'v': 'abc'})
            with self.assertRaises(ValueError): harness.read_bounded_evidence(path, limit=11)
            with self.assertRaises(ValueError): assemble.write_private(root, 'too-big.json', {'v':'abc'}, limit=11)
            self.assertFalse((root / 'too-big.json').exists())

    def test_component_budget_is_cumulative(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp); root.chmod(0o700)
            assemble.write_private(root, 'one.json', {'v':1})
            budget = [15]
            self.assertEqual(assemble.read_private(root / 'one.json', budget=budget), {'v':1})
            with self.assertRaises(ValueError): assemble.read_private(root / 'one.json', budget=budget)

class PriorAccuracyTests(unittest.TestCase):
    def setUp(self):
        self.original = json.loads((ROOT / 'acceptance/fixtures/golden/corpus.json').read_text())
        self.current = copy.deepcopy(self.original)
        self.runs = [{'case_id': c['id'], 'status': 'delivered', 'fallback_chunks': 0,
                      'raw_asr': c['asr_reference'], 'text': c['oracle']} for c in self.original['clips']]
        self.index = next(i for i, c in enumerate(self.original['clips']) if c['category'] == 'number')

    def test_actual_failure_on_unchanged_fixture_is_required(self):
        self.runs[self.index]['text'] = 'unrelated words'
        self.assertTrue(harness.qualifying_prior_accuracy_failure(self.original, self.current, self.runs))
        changed = copy.deepcopy(self.current)
        changed['clips'][self.index]['pcm_sha256'] = '0' * 64
        self.assertFalse(harness.qualifying_prior_accuracy_failure(self.original, changed, self.runs))
        changed = copy.deepcopy(self.current)
        del changed['clips'][self.index]
        self.assertFalse(harness.qualifying_prior_accuracy_failure(self.original, changed, self.runs))

    def test_completion_or_latency_failure_cannot_trigger_escalation(self):
        self.assertFalse(harness.qualifying_prior_accuracy_failure(self.original, self.current, self.runs))
        self.runs[self.index].update(status='asr_timeout', text='', fallback_chunks=0)
        self.assertFalse(harness.qualifying_prior_accuracy_failure(self.original, self.current, self.runs))
        self.runs[self.index].update(status='delivered', fallback_chunks=1)
        self.assertFalse(harness.qualifying_prior_accuracy_failure(self.original, self.current, self.runs))
        self.runs.pop()
        self.assertFalse(harness.qualifying_prior_accuracy_failure(self.original, self.current, self.runs))

class CudaResidencyTests(unittest.TestCase):
    def setUp(self):
        self.workers = {'asr': {'pid': 11, 'start_ticks': 41, 'exe_dev': 1, 'exe_ino': 101},
                        'llm': {'pid': 12, 'start_ticks': 42, 'exe_dev': 1, 'exe_ino': 102}}
        self.sockets = {role: {'socket': True, 'mode': 0o600, 'uid': 123, 'dev': 2, 'ino': ino}
                        for role, ino in (('asr', 201), ('llm', 202))}
        self.processes = [dict(self.workers[k], uid=123, userns_inode=10, netns_inode=30, rss_bytes=500)
                          for k in ('asr', 'llm')]
        def tree(start, end):
            return {'started_ns': start, 'monotonic_ns': end, 'complete': True,
                    'processes': copy.deepcopy(self.processes),
                    'sockets': {'asr.sock': copy.deepcopy(self.sockets['asr']), 'llm.sock': copy.deepcopy(self.sockets['llm'])}}
        self.collection = {
            'provenance': {'uid': 123, 'userns_inode': 10, 'netns_inode': 30, 'gpu_uuid': 'GPU-aaaa'},
            'process_samples': [tree(2_030_000_000, 2_040_000_000), tree(2_070_000_000, 2_080_000_000)],
            'gpu_samples': [{'start_ns': 2_050_000_000, 'end_ns': 2_060_000_000,
                             'device_bytes': 1000, 'process_bytes': {'11': 300, '12': 400},
                             'product_name': 'NVIDIA GeForce RTX 2050'}],
            'requests': [{'id': 2, 'mode': 'dictation', 'cohort': 'warm'}],
            'results': [{'utterance_id': 2, 'mode': 'dictation', 'cohort': 'warm', 'status': 'delivered',
                         'fallback_reason': None, 'fallback_chunks': 0, 'stop_monotonic_ns': 2_000_000_000,
                         'terminal_monotonic_ns': 2_110_000_000, 'stop_to_stage2_done_us': 100_000,
                         'terminal_workers': copy.deepcopy(self.workers), 'terminal_sockets': copy.deepcopy(self.sockets),
                         'warm_observation': {'prime_id': 1, 'cold_notice': False,
                                              'workers': self.workers, 'sockets': self.sockets}}]}

    def test_positive_same_sample_and_stable_workers(self):
        self.assertEqual(harness.cuda_residency_evidence(self.collection, 'GPU-aaaa'), 700)

    def test_reject_unbound_recycled_or_nonoverlapping_samples(self):
        cases = []
        c = copy.deepcopy(self.collection); c['gpu_samples'][0]['process_bytes']['12'] = 0; cases.append(c)
        c = copy.deepcopy(self.collection); c['gpu_samples'][0]['process_bytes'] = {'11': 300, '99': 400}; cases.append(c)
        c = copy.deepcopy(self.collection); c['process_samples'][1]['processes'][1]['start_ticks'] += 1; cases.append(c)
        c = copy.deepcopy(self.collection); c['process_samples'][1]['processes'][1]['exe_ino'] += 1; cases.append(c)
        c = copy.deepcopy(self.collection); c['process_samples'][1]['sockets']['llm.sock']['ino'] += 1; cases.append(c)
        c = copy.deepcopy(self.collection); c['process_samples'][1]['started_ns'] = 2_055_000_000; cases.append(c)
        c = copy.deepcopy(self.collection); c['gpu_samples'][0]['end_ns'] = 2_105_000_000; cases.append(c)
        c = copy.deepcopy(self.collection); c['gpu_samples'][0]['device_bytes'] = 699; cases.append(c)
        c = copy.deepcopy(self.collection); c['results'][0]['fallback_chunks'] = 1; cases.append(c)
        c = copy.deepcopy(self.collection); c['results'][0]['status'] = 'failed'; cases.append(c)
        c = copy.deepcopy(self.collection); c['results'][0]['terminal_workers']['llm']['start_ticks'] += 1; cases.append(c)
        c = copy.deepcopy(self.collection); c['results'][0]['terminal_sockets']['llm']['ino'] += 1; cases.append(c)
        c = copy.deepcopy(self.collection); c['results'][0]['cohort'] = c['requests'][0]['cohort'] = 'controlled_cold'; cases.append(c)
        c = copy.deepcopy(self.collection); c['gpu_samples'][0]['end_ns'] = c['gpu_samples'][0]['start_ns']; cases.append(c)
        c = copy.deepcopy(self.collection); c['process_samples'][0]['monotonic_ns'] = c['process_samples'][1]['started_ns'] + 1; cases.append(c)
        for bad in cases:
            with self.subTest(index=cases.index(bad)):
                with self.assertRaises(ValueError): harness.cuda_residency_evidence(bad, 'GPU-aaaa')
        with self.assertRaises(ValueError): harness.cuda_residency_evidence(self.collection, 'GPU-bbbb')

class CudaGenerationObservationTests(unittest.TestCase):
    def test_reads_verified_config_and_server_without_running_any_binary(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = pathlib.Path(tmp)
            config = home / '.config/vold/models.toml'; config.parent.mkdir(parents=True)
            models = home / '.local/share/vold/models'; models.mkdir(parents=True)
            server = models / 'server'; server.write_bytes(b'controlled fixture server')
            asr = home / 'asr'; asr.write_bytes(b'controlled fixture asr')
            digest = hashlib.sha256(server.read_bytes()).hexdigest()
            manifest = ('[[artifacts]]\nname = "llama-server"\nfilename = "server"\n'
                        'revision = "fixture"\nruntime_version = "fixture"\nsha256 = "' + digest + '"\n').encode()
            config.write_bytes(manifest)
            observation = harness.observe_cuda_generation(home, asr, manifest)
            self.assertEqual(observation['manifest_sha256'], hashlib.sha256(manifest).hexdigest())
            self.assertEqual(observation['server_sha256'], digest)
            server.write_bytes(b'changed')
            with self.assertRaises(ValueError): harness.observe_cuda_generation(home, asr, manifest)
            config.write_bytes(b'wrong config')
            with self.assertRaises(ValueError): harness.observe_cuda_generation(home, asr, manifest)

class CudaGenerationTests(unittest.TestCase):
    def setUp(self):
        self.manifest = harness.selected_manifest('cuda')
        import hashlib, tomllib
        self.digest = hashlib.sha256(self.manifest).hexdigest()
        self.pins = {r['name']: r['sha256'] for r in tomllib.loads(self.manifest.decode())['artifacts']}
        self.generation = {'model_profile': 'cuda', 'manifest_sha256': self.digest,
                           'server_sha256': self.pins['llama-server'], 'server_dev': 1, 'server_ino': 102,
                           'asr_dev': 1, 'asr_ino': 101}
        worker = {'asr': {'pid':11, 'start_ticks':41, 'exe_dev':1, 'exe_ino':101},
                  'llm': {'pid':12, 'start_ticks':42, 'exe_dev':1, 'exe_ino':102}}
        self.collection = {'provenance':{'uid':123}, 'generation_before':copy.deepcopy(self.generation),
                           'generation_after':copy.deepcopy(self.generation),
                           'results':[{'terminal_sockets':{'asr':{'socket':True,'uid':123,'mode':0o600,'dev':2,'ino':201},'llm':{'socket':True,'uid':123,'mode':0o600,'dev':2,'ino':202}}, 'mode':'dictation', 'status':'delivered', 'fallback_reason':None, 'fallback_chunks':0, 'terminal_workers':worker, 'warm_observation':{'workers':copy.deepcopy(worker)}}]}

    def test_requires_bound_stable_composed_generation_and_all_relaunches(self):
        self.assertTrue(harness.validate_cuda_generation(self.collection, self.digest, self.pins))
        for change in ('profile','manifest','server_hash','server_inode','asr_inode','worker','relaunch','missing_workers','missing_asr','missing_llm','aliased_exe','aliased_socket'):
            bad = copy.deepcopy(self.collection)
            if change == 'profile': bad['generation_before']['model_profile'] = 'cpu'
            elif change == 'manifest': bad['generation_before']['manifest_sha256'] = '0' * 64
            elif change == 'server_hash': bad['generation_before']['server_sha256'] = '0' * 64
            elif change == 'server_inode': bad['generation_after']['server_ino'] += 1
            elif change == 'asr_inode': bad['generation_after']['asr_ino'] += 1
            elif change == 'worker': bad['results'][0]['terminal_workers']['llm']['exe_ino'] += 1
            elif change == 'relaunch': bad['results'].append({'terminal_workers':{'llm':{'pid':20, 'start_ticks':90, 'exe_dev':1, 'exe_ino':999}}})
            elif change == 'missing_workers': bad['results'][0]['terminal_workers'] = None
            elif change == 'missing_asr': bad['results'][0]['terminal_workers']['asr'] = None
            elif change == 'missing_llm': bad['results'][0]['terminal_workers']['llm'] = None
            elif change == 'aliased_exe':
                for name in ('generation_before', 'generation_after'): bad[name]['server_ino'] = bad[name]['asr_ino']
            else: bad['results'][0]['terminal_sockets']['llm'] = copy.deepcopy(bad['results'][0]['terminal_sockets']['asr'])
            with self.subTest(change=change), self.assertRaises(ValueError):
                harness.validate_cuda_generation(bad, self.digest, self.pins)

if __name__ == '__main__': unittest.main()
