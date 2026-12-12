"""Synthetic schema tests only; not reference observations."""
import copy, hashlib, json, os, pathlib, subprocess, tempfile, tomllib, unittest
from types import SimpleNamespace
from unittest import mock
import assemble
import harness
ROOT = pathlib.Path(__file__).resolve().parents[2]
def seal(v):
    v['digest'] = harness.record_digest({k:x for k,x in v.items() if k != 'digest'})
    return v

def synthetic_package():
    cp = ROOT/'acceptance/fixtures/golden/corpus.json'; corpus = json.loads(cp.read_text()); mp = ROOT/'models/reference-models.toml'
    pins = {x['name']:x['sha256'] for x in tomllib.loads(mp.read_text())['artifacts']}; h = harness.file_digest('/usr/bin/true')
    roles=('stream','paced','asr','voldctl','at49','gpu_monitor','stage_driver')
    revision=subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip()
    hardware={'cpu_model':'AMD Ryzen 5 7535HS with Radeon Graphics','boot_id':'1'*36}
    build = {'source_sha256':harness.source_identity(),'corpus_sha256':harness.file_digest(cp),'manifest_sha256':harness.file_digest(mp),'artifacts':pins,'revision':revision,'source_build_attestation':'synthetic schema test','gpu_uuid':'GPU-aaaa','hardware':hardware,'executables':{x:h for x in roles},'executable_paths':{x:'/usr/bin/true' for x in roles}}
    base=seal({'schema':1,'uid':123,'userns_inode':10,'netns_inode':20}); ns={'uid':123,'userns_inode':10,'netns_inode':30,'namespace_baseline_digest':base['digest']}
    packets={'lo':{'rx_packets':0,'tx_packets':0}}; sock={'socket':True,'mode':0o600,'uid':123,'dev':1,'ino':5}
    workers={'asr':{'pid':11,'start_ticks':10,'exe_dev':1,'exe_ino':10},'llm':{'pid':12,'start_ticks':11,'exe_dev':1,'exe_ino':11}}
    warm={'prime_id':1,'cold_notice':False,'sockets':{'asr':sock,'llm':sock},'workers':workers}
    exe = os.stat('/usr/bin/true')
    proc={'pid':11,'uid':123,'netns_inode':30,'userns_inode':10,'rss_bytes':1048576,'exe_dev':exe.st_dev,'exe_ino':exe.st_ino}
    collections=[]; golden=[]; bench=[]
    for profile in ('default','code','prompt','document'):
        idx=len(collections); prov={'mode':'reference','runner':'paced',**ns,**hardware,'binary_sha256':h,'asr_sha256':h,'profile':profile,'gpu_monitor_sha256':h,'gpu_uuid':'GPU-aaaa'}
        requests=[{'id':1,'mode':'dictation','cohort':'prime','pcm_sha256':corpus['clips'][0]['pcm_sha256'],'pcm_bytes':corpus['clips'][0]['pcm_bytes']}]
        results=[{'utterance_id':1,'mode':'dictation','cohort':'prime','status':'delivered','fallback_reason':None,'post_vad_ms':1000,'requested_samples':corpus['clips'][0]['pcm_bytes']//2,'stop_to_stage2_done_us':100000,'stop_to_terminal_ms':110,'capture_completed':True,'pretrigger_monotonic_ns':1000000000,'stop_monotonic_ns':1000000000,'terminal_monotonic_ns':1100000000,'terminal_sockets':warm['sockets'],'terminal_workers':workers}]
        def add(case, cohort='warm', band='short', mode='dictation'):
            n=len(requests)+1; requests.append({'id':n,'mode':mode,'cohort':cohort,'pcm_sha256':case['pcm_sha256'],'pcm_bytes':case['pcm_bytes']})
            start=1000000000 + (n - 1) * 100000000
            results.append({'utterance_id':n,'mode':mode,'cohort':cohort,'status':'delivered','raw_asr':case['asr_reference'],'text':case['oracle'],'fallback_reason':None,'post_vad_ms':{'short':1000,'medium':5000,'long':16000,'command':1000}[band],'total_chunks':0 if mode=='command' else 1,'fallback_chunks':0,'stop_to_stage2_done_us':100000,'chunk_durations_us':[90000] if band=='long' else None,'capture_completed':True,'requested_samples':case['pcm_bytes']//2,'paced_capture_us':case['pcm_bytes']*1000000//32000,'pretrigger_monotonic_ns':start,'stop_monotonic_ns':start,'terminal_monotonic_ns':start+100000000,'warm_observation':warm,'unload_confirmed':True,'idle_elapsed_ms':600000})
            return n
        for case in (x for x in corpus['clips'] if x['profile']==profile):
            ident=add(case); requests[-1]['case_id']=case['id']; golden.append({'collection':idx,'utterance_id':ident,'case_id':case['id']})
        if profile=='default':
            for band in ('short','medium','long','command'):
                for _ in range(50):
                    ident=add(corpus['clips'][0],band=band,mode='command' if band=='command' else 'dictation')
                    if band in ('medium','long'):
                        requests[-1]['pcm_bytes'] = results[-1]['post_vad_ms'] * 32
                        requests[-1]['pcm_sha256'] = ('c' if band == 'medium' else 'd') * 64
                        results[-1]['requested_samples'] = requests[-1]['pcm_bytes']//2
                        results[-1]['paced_capture_us'] = results[-1]['post_vad_ms'] * 1000
                    requests[-1]['band']=band
                    bench.append({'collection':idx,'utterance_id':ident,'band':band})
            for cohort,count in (('controlled_cold',50),('actual_idle',1)):
                for _ in range(count):
                    ident=add(corpus['clips'][0],cohort=cohort); requests[-1]['band']='short'; bench.append({'collection':idx,'utterance_id':ident,'band':'short'})
        shift = idx * 1000000000000
        for result in results:
            for key in ('pretrigger_monotonic_ns', 'stop_monotonic_ns', 'terminal_monotonic_ns'):
                result[key] += shift
        end = results[-1]['terminal_monotonic_ns']
        stamps = range(1000000000 + shift, end + 1, 50000000)
        local_samples = [{'monotonic_ns': t, 'complete': True, 'processes': [proc],
                          'sockets': {'asr.sock': sock, **({'llm.sock': sock} if t == 1000000000 + shift else {})}}
                         for t in stamps]
        local_gpu = [{'start_ns': t, 'end_ns': t + 1000, 'device_bytes': 17*1048576,
                      'process_bytes': {'11': 8*1048576}, 'product_name': 'NVIDIA GeForce RTX 2050'}
                     for t in range(1000000000 + shift, end + 1, 1000000000)]
        collections.append(seal({'provenance':prov,'packet_before':packets,'packet_after':packets,'sample_interval_ms':50,'started_ns':1000000000+shift,'finished_ns':end,'process_samples':local_samples,'gpu_samples':local_gpu,'requests':requests,'results':results}))
    rows=[{'case_id':c['id'],'input':c['asr_reference'],'first':c['asr_reference'] + (' ' if c['profile'] in ('default','document') else ''),'second':c['asr_reference'] + (' ' if c['profile'] in ('default','document') else ''),'fallback_chunks':0,'asr_adapter':'injected','requests':0} for c in corpus['clips']]
    source=harness.file_digest(ROOT/'acceptance/m1/driver/src/main.rs'); rule=seal({'kind':'at33_stage','rows':rows,'corpus_sha256':build['corpus_sha256'],'source_sha256':source,'binary_sha256':h})
    text=' '.join(['word']*450); faults=seal({'kind':'stage_faults','binary_sha256':h,'source_sha256':source,'results':{'at34c':{'input':text,'output':text+' ','rule_output':text+' ','profile':'default','rule_fallback_chunks':0,'rule_total_chunks':1,'rule_asr_adapter':'injected','requests':0,'fallback_reason':'llm_unavailable','fallback_chunks':1,'total_chunks':1,'duration_ms':70000,'asr_adapter':'injected'},'at43a':{'output':'safe text','rule_output':'safe text','fallback_reason':'truncated','fallback_chunks':1,'completion_requests':1,'asr_adapter':'injected'}}})
    models=seal({'kind':'offline_models','install_exit':0,'verify_exit':0,'binary_sha256':h,'pins_sha256':build['manifest_sha256'],'packet_before':packets,'packet_after':packets,**ns,**hardware})
    at49=seal({'kind':'native_at49','binary_sha256':h,'worker_sha256':h,'pcm_sha256':corpus['clips'][0]['pcm_sha256'],'source_sha256':harness.file_digest(ROOT/'acceptance/m1/driver/src/bin/at49.rs'),'switch_template_sha256':harness.file_digest(ROOT/'acceptance/m1/at49_switch.py.in'),'packet_before':packets,'packet_after':packets,'first_status':'asr_timeout','next_start':'recording','second_status':'delivered','first_pcm_removed':True,'second_pcm_removed':True,'real_worker_exec':True,'sockets_removed':True,'request_to_terminal_us':3950000,'asr_stage_us':3950000,**ns,**hardware})
    st = os.stat('/usr/bin/true')
    def process(pid, rss):
        return {'pid':pid,'start_ticks':pid,'exe_dev':st.st_dev,'exe_ino':st.st_ino,
                'uid':123,'netns_inode':30,'userns_inode':10,'rss_bytes':rss}
    root, asr_proc, llama = process(101, 30000000), process(102, 60000000), process(103, 1000)
    socket = {'socket':True,'mode':0o600,'uid':123,'dev':1,'ino':5}
    before = {'monotonic_ns':1000000000,'complete':True,'processes':[root, asr_proc, llama],
              'sockets':{'asr.sock':socket,'llm.sock':socket}}
    after = {'monotonic_ns':601000000000,'complete':True,'processes':[root, asr_proc],
             'sockets':{'asr.sock':socket}}
    idle_memory = seal({'kind':'stream_idle_memory','mode':'reference',**ns,**hardware,
                 'binary_sha256':h,'asr_sha256':h,'llama_sha256':pins['llama-server'],
                 'llama_dev':st.st_dev,'llama_ino':st.st_ino,'packet_before':packets,'packet_after':packets,
                 'prime':{'status':'delivered','fallback_chunks':0,'fallback_reason':None,'completed_ns':1000000000,'pcm_sha256':corpus['clips'][0]['pcm_sha256']},
                 'roles':{'root':root,'asr':asr_proc,'llama':llama},'before':before,'after':after,'llama_pid_gone':True})
    figs={x:100000 for x in ('warm_short_p50','warm_short_p95','warm_medium_p50','warm_medium_p95','warm_long_p50','warm_long_p95','warm_command_p50','warm_command_p95','cold_p50','cold_p95')}
    figs.update(warm_long_chunk_p50=90000,warm_long_chunk_p95=90000,actual_idle_samples=[100000])
    figs.update(device_vram_sampled_peak_bytes=17*1048576,owned_vram_sampled_peak_bytes=8*1048576,active_tree_rss_sampled_peak_bytes=1048576,paced_root_rss_sampled_peak_bytes=1048576,idle_tree_rss_bytes=90000000,idle_daemon_rss_bytes=30000000)
    decisions={'oq01':'0.5B-cpu','oq03':{k:{'disposition':'accepted','owner':'schema test','measurement_digest':harness.record_digest({'name':k,'value':v})} for k,v in figs.items()}}
    return seal({'schema':1,'mode':'self_test','build':build,'namespace_baseline':base,'idle_memory':idle_memory,'collections':collections,'golden_refs':golden,'benchmark_refs':bench,'at33':rule,'stage_faults':faults,'offline_models':models,'at49':at49,'decisions':decisions})

def synthetic_cuda_package():
    package = synthetic_package()
    prior = {key: copy.deepcopy(package[key]) for key in ('build', 'namespace_baseline', 'collections', 'offline_models', 'golden_refs')}
    prior['build']['source_sha256'] = harness.source_identity(prior['build']['revision'])
    prior['build']['hardware']['boot_id'] = '2' * 36
    prior['offline_models']['boot_id'] = '2' * 36; seal(prior['offline_models'])
    for collection in prior['collections']:
        collection['provenance']['boot_id'] = '2' * 36
        keep = {r['id'] for r in collection['requests'] if r.get('cohort') == 'prime' or 'case_id' in r}
        collection['requests'] = [r for r in collection['requests'] if r['id'] in keep]
        collection['results'] = [r for r in collection['results'] if r['utterance_id'] in keep]
        seal(collection)
    corpus = json.loads((ROOT/'acceptance/fixtures/golden/corpus.json').read_text())
    number = next(c['id'] for c in corpus['clips'] if c['category'] == 'number')
    ref = next(r for r in prior['golden_refs'] if r['case_id'] == number)
    collection = prior['collections'][ref['collection']]
    next(r for r in collection['results'] if r['utterance_id'] == ref['utterance_id'])['text'] = 'unrelated words'
    seal(collection)
    package['prior_cpu'] = prior
    document = harness.selected_manifest('cuda'); digest = hashlib.sha256(document).hexdigest()
    pins = {r['name']:r['sha256'] for r in tomllib.loads(document.decode())['artifacts']}
    package['build'].update(model_profile='cuda',manifest_sha256=digest,embedded_manifest_sha256=digest,artifacts=pins)
    package['offline_models'].update(model_profile='cuda',pins_sha256=digest,embedded_manifest_sha256=digest)
    seal(package['offline_models'])
    st = os.stat('/usr/bin/true'); server_st = os.stat('/usr/bin/false')
    generation = {'model_profile':'cuda','manifest_sha256':digest,'server_sha256':pins['llama-server'],
                  'server_dev':server_st.st_dev,'server_ino':server_st.st_ino,'asr_dev':st.st_dev,'asr_ino':st.st_ino}
    workers = {'asr':{'pid':11,'start_ticks':10,'exe_dev':st.st_dev,'exe_ino':st.st_ino},
               'llm':{'pid':12,'start_ticks':11,'exe_dev':server_st.st_dev,'exe_ino':server_st.st_ino}}
    for index, collection in enumerate(package['collections']):
        collection['generation_before'] = copy.deepcopy(generation); collection['generation_after'] = copy.deepcopy(generation)
        socket_pair = {role:copy.deepcopy(collection['results'][0]['terminal_sockets'][role]) for role in ('asr','llm')}; socket_pair['llm']['ino'] += 1
        for result in collection['results']:
            if result.get('warm_observation'):
                result['warm_observation'] = copy.deepcopy(result['warm_observation']); result['warm_observation']['workers'] = copy.deepcopy(workers); result['warm_observation']['sockets'] = copy.deepcopy(socket_pair)
            if result['status'] == 'delivered':
                result['terminal_workers'] = copy.deepcopy(workers)
                result['terminal_sockets'] = copy.deepcopy(socket_pair)
        for sample in collection['process_samples']:
            sample['started_ns'] = sample['monotonic_ns'] - 1000
            sample['processes'] = [dict(pid=10,start_ticks=9,exe_dev=st.st_dev,exe_ino=st.st_ino,uid=123,netns_inode=30,userns_inode=10,rss_bytes=524288)] + [dict(workers[r],uid=123,netns_inode=30,userns_inode=10,rss_bytes=262144) for r in ('asr','llm')]
            sample['sockets'] = {'asr.sock':copy.deepcopy(collection['results'][0]['terminal_sockets']['asr']),
                                 'llm.sock':copy.deepcopy(collection['results'][0]['terminal_sockets']['llm'])}
        for sample in collection['gpu_samples']:
            sample['process_bytes'] = {'11':4*1048576,'12':4*1048576}
        if index == 0:
            sample = copy.deepcopy(collection['gpu_samples'][0]);sample['start_ns']=1_110_000_000;sample['end_ns']=1_110_001_000
            collection['gpu_samples'].insert(1,sample)
        seal(collection)
    package['idle_memory']['llama_sha256'] = pins['llama-server']; seal(package['idle_memory'])
    root_rss = 524288
    package['decisions']['oq03']['paced_root_rss_sampled_peak_bytes']['measurement_digest'] = harness.record_digest({'name':'paced_root_rss_sampled_peak_bytes','value':root_rss})
    package['decisions']['oq01'] = '1.5B-cuda'
    package['decisions']['oq03']['concurrent_worker_vram_sampled_peak_bytes'] = {
        'disposition':'accepted','owner':'schema test','measurement_digest':harness.record_digest({'name':'concurrent_worker_vram_sampled_peak_bytes','value':8*1048576})}
    return seal(package)

def schema_only(package):
    try:
        with mock.patch('harness.validate_cold_observation', return_value=True):
            return harness._verify_reference_evidence(package)
    except (OSError, ValueError, TypeError, KeyError, IndexError, AttributeError, OverflowError):
        return {'reference_pass':False,'status':'invalid or incomplete reference evidence'}

class EvidenceSchemaTests(unittest.TestCase):
    def test_cuda_snapshot_binds_composed_manifest_and_checks_embedded_cli(self):
        with tempfile.TemporaryDirectory() as temp:
            args = SimpleNamespace(directory=pathlib.Path(temp), output='build.json', gpu_uuid='GPU-aaaa',
                attestation='controlled test', model_profile='cuda',
                **{role:pathlib.Path('/usr/bin/true') for role in assemble.ROLES})
            with mock.patch('harness.source_identity', return_value='a' * 64), \
                 mock.patch('harness.check_embedded_manifest') as check, mock.patch('builtins.print'):
                assemble.snapshot(args)
            build = assemble.read_private(pathlib.Path(temp) / 'build.json')
            document = harness.selected_manifest('cuda')
            self.assertEqual(build['model_profile'], 'cuda')
            self.assertEqual(build['manifest_sha256'], hashlib.sha256(document).hexdigest())
            self.assertEqual(build['embedded_manifest_sha256'], hashlib.sha256(document).hexdigest())
            self.assertEqual(build['artifacts'], {row['name']: row['sha256'] for row in tomllib.loads(document.decode())['artifacts']})
            check.assert_called_once_with('/usr/bin/true', 'cuda')

    def test_prior_cpu_trigger_requires_source_bound_real_accuracy_failure(self):
        package = synthetic_package()
        prior = {key: copy.deepcopy(package[key]) for key in ('build', 'namespace_baseline', 'collections', 'offline_models', 'golden_refs')}
        prior['build']['source_sha256'] = harness.source_identity(prior['build']['revision'])
        for collection in prior['collections']:
            keep = {r['id'] for r in collection['requests'] if r.get('cohort') == 'prime' or 'case_id' in r}
            collection['requests'] = [r for r in collection['requests'] if r['id'] in keep]
            collection['results'] = [r for r in collection['results'] if r['utterance_id'] in keep]
            seal(collection)
        corpus = json.loads((ROOT / 'acceptance/fixtures/golden/corpus.json').read_text())
        target = next(ref for ref in prior['golden_refs'] if corpus['clips'][int(ref['case_id'][1:]) - 1]['category'] == 'number')
        result = next(r for r in prior['collections'][target['collection']]['results'] if r['utterance_id'] == target['utterance_id'])
        result['text'] = 'unrelated words'
        seal(prior['collections'][target['collection']])
        self.assertTrue(harness.validate_prior_cpu_evidence(prior, corpus, package['build']))
        for change in ('source', 'offline', 'cpu_profile', 'duplicate', 'no_accuracy', 'fallback', 'cpu_model', 'gpu', 'revision', 'command', 'cuda_generation', 'cuda_embedded'):
            bad = copy.deepcopy(prior)
            collection = bad['collections'][target['collection']]
            row = next(r for r in collection['results'] if r['utterance_id'] == target['utterance_id'])
            if change == 'source': bad['build']['source_sha256'] = '0' * 64
            elif change == 'offline': bad['offline_models']['pins_sha256'] = '0' * 64; seal(bad['offline_models'])
            elif change == 'cpu_profile': bad['build']['model_profile'] = 'cuda'
            elif change == 'duplicate': bad['golden_refs'].append(copy.deepcopy(target))
            elif change == 'cpu_model': bad['build']['hardware']['cpu_model'] = 'wrong CPU'
            elif change == 'gpu': bad['build']['gpu_uuid'] = 'GPU-bbbb'
            elif change == 'revision': bad['build']['revision'] = '0' * 40
            elif change == 'cuda_generation': collection['generation_before'] = {'model_profile':'cuda'}; seal(collection)
            elif change == 'cuda_embedded': bad['offline_models']['embedded_manifest_sha256'] = bad['build']['manifest_sha256']; seal(bad['offline_models'])
            elif change == 'command':
                request = next(r for r in collection['requests'] if r['id'] == target['utterance_id'])
                request['mode'] = row['mode'] = 'command'; seal(collection)
            elif change == 'no_accuracy': row['text'] = corpus['clips'][int(target['case_id'][1:]) - 1]['oracle']; seal(collection)
            else: row['fallback_chunks'] = 1; seal(collection)
            with self.subTest(change=change), self.assertRaises(ValueError):
                harness.validate_prior_cpu_evidence(bad, corpus, package['build'])

    def test_complete_cuda_package_preserves_all_gates_and_rejects_relabeling(self):
        package = synthetic_cuda_package()
        self.assertTrue(schema_only(package)['reference_pass'])
        for change in ('prior', 'embedded', 'offline', 'generation', 'resident', 'owner', 'cpu_relabel', 'golden_monitor', 'golden_runner', 'golden_command', 'reused_history', 'unobserved_worker', 'terminal_identity', 'root_alias'):
            bad = copy.deepcopy(package)
            if change == 'prior': bad.pop('prior_cpu')
            elif change == 'embedded': bad['build']['embedded_manifest_sha256'] = '0' * 64
            elif change == 'offline': bad['offline_models']['model_profile'] = 'cpu'; seal(bad['offline_models'])
            elif change == 'generation': bad['collections'][0]['generation_after']['server_ino'] += 1; seal(bad['collections'][0])
            elif change == 'resident':
                for collection in bad['collections']:
                    for sample in collection['gpu_samples']: sample['process_bytes']['12'] = 0
                    seal(collection)
            elif change == 'owner': bad['decisions']['oq01'] = '0.5B-cpu'
            elif change == 'golden_monitor': bad['collections'][1]['provenance']['gpu_monitor_sha256'] = '0' * 64; seal(bad['collections'][1])
            elif change == 'golden_runner': bad['collections'][1]['provenance']['runner'] = 'stream'; seal(bad['collections'][1])
            elif change == 'reused_history':
                bad['prior_cpu']['build']['hardware']['boot_id'] = bad['build']['hardware']['boot_id']
                bad['prior_cpu']['offline_models']['boot_id'] = bad['build']['hardware']['boot_id']; seal(bad['prior_cpu']['offline_models'])
                for col in bad['prior_cpu']['collections']: col['provenance']['boot_id'] = bad['build']['hardware']['boot_id']; seal(col)
            elif change == 'unobserved_worker':
                for sample in bad['collections'][1]['process_samples']: sample['processes'] = [p for p in sample['processes'] if p['pid'] != 12]
                seal(bad['collections'][1])
            elif change == 'terminal_identity':
                row = next(r for r in bad['collections'][1]['results'] if r.get('cohort') == 'warm')
                row['terminal_workers']['llm']['start_ticks'] += 1; seal(bad['collections'][1])
            elif change == 'root_alias':
                for sample in bad['collections'][1]['process_samples']: sample['processes'][0]['pid'] = 11
                seal(bad['collections'][1])
            elif change == 'golden_command':
                ref = bad['golden_refs'][0]; col = bad['collections'][ref['collection']]
                next(r for r in col['requests'] if r['id'] == ref['utterance_id'])['mode'] = 'command'
                next(r for r in col['results'] if r['utterance_id'] == ref['utterance_id'])['mode'] = 'command'; seal(col)
            else: bad['build']['model_profile'] = 'cpu'
            with self.subTest(change=change): self.assertFalse(schema_only(seal(bad))['reference_pass'])

    def test_cuda_profile_alone_cannot_enable_reference_pass(self):
        package = synthetic_package()
        package['build']['model_profile'] = 'cuda'
        with self.assertRaisesRegex(ValueError, 'CUDA reference qualification'):
            harness._verify_reference_evidence(seal(package))

    def test_reference_cpu_matches_owner_approved_model(self):
        package = synthetic_package()
        self.assertTrue(schema_only(package)['reference_pass'])
        for cpu_model in ('AMD Ryzen 7 7535HS with Radeon Graphics', 'AMD Ryzen 5 7535HSX'):
            with self.subTest(cpu_model=cpu_model):
                invalid = copy.deepcopy(package)
                invalid['build']['hardware']['cpu_model'] = cpu_model
                with self.assertRaisesRegex(ValueError, 'reference CPU identity missing'):
                    harness._verify_reference_evidence(seal(invalid))

    def test_known_wrong_revision_is_rejected(self):
        package = synthetic_package()
        package['build']['revision'] = subprocess.check_output(['git', 'rev-parse', 'HEAD^'], cwd=ROOT, text=True).strip()
        self.assertFalse(schema_only(seal(package))['reference_pass'])

    def test_tree_identity_accepts_evidence_only_commit_and_rejects_changed_source(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp)
            def git(*args):
                return subprocess.check_output(['git', '-C', str(root), *args], stderr=subprocess.DEVNULL).decode().strip()
            git('init', '-q')
            git('config', 'user.name', 'Test')
            git('config', 'user.email', 'test@example.invalid')
            for name in ('Cargo.toml', 'Cargo.lock', 'models/reference-models.toml', 'models/qwen-cuda-overlay.toml', 'acceptance/m1/harness.py'):
                path = root / name; path.parent.mkdir(parents=True, exist_ok=True); path.write_text(name)
            git('add', '.'); git('commit', '-qm', 'source')
            original = git('rev-parse', 'HEAD')
            (root / 'evidence.txt').write_text('evidence')
            git('add', '.'); git('commit', '-qm', 'evidence')
            evidence = git('rev-parse', 'HEAD')
            with mock.patch.object(harness, '__file__', str(root / 'acceptance/m1/harness.py')):
                self.assertEqual(harness.source_identity(), harness.source_identity(original))
                self.assertEqual(harness.source_identity(), harness.source_identity(evidence))
                overlay = root / 'models/qwen-cuda-overlay.toml'
                overlay.write_text('changed overlay')
                self.assertNotEqual(harness.source_identity(), harness.source_identity(evidence))
                overlay.write_text('models/qwen-cuda-overlay.toml')
                (root / 'Cargo.toml').write_text('changed')
                self.assertNotEqual(harness.source_identity(), harness.source_identity(evidence))
                git('add', '.'); git('commit', '-qm', 'source change')
                self.assertNotEqual(harness.source_identity(original), harness.source_identity(git('rev-parse', 'HEAD')))

    def test_snapshot_rejects_uncommitted_scoped_source(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp)
            args = SimpleNamespace(directory=root, output='build.json', gpu_uuid='GPU-aaaa', attestation='controlled test',
                **{role:pathlib.Path('/usr/bin/true') for role in assemble.ROLES})
            probe = ROOT / 'acceptance/m1/snapshot-dirty-probe'
            try:
                with probe.open('x') as stream: stream.write('uncommitted source')
                with self.assertRaisesRegex(ValueError, 'source differs'):
                    assemble.snapshot(args)
                self.assertFalse((root / 'build.json').exists())
            finally:
                probe.unlink(missing_ok=True)

    def test_private_snapshot_and_observation_permissions(self):
        with tempfile.TemporaryDirectory() as temp:
            root=pathlib.Path(temp); args=SimpleNamespace(directory=root,output='build.json',gpu_uuid='GPU-aaaa',attestation='controlled test',
                **{role:pathlib.Path('/usr/bin/true') for role in assemble.ROLES})
            with mock.patch('builtins.print'):
                assemble.snapshot(args)
            path=root/'build.json'; build=assemble.read_private(path)
            self.assertEqual(build['source_sha256'],harness.source_identity())
            self.assertEqual(os.stat(path).st_mode & 0o777,0o600)
            path.chmod(0o644)
            with self.assertRaises(ValueError): assemble.read_private(path)
            (root/'link').symlink_to(path)
            with self.assertRaises(OSError): assemble.read_private(root/'link')

    def test_positive_and_corrupted_synthetic_packages(self):
        package=synthetic_package(); self.assertFalse(harness.verify_evidence(package)['reference_pass'])
        passed=schema_only(package); self.assertTrue(passed['reference_pass'])
        self.assertEqual((passed['completion']['completed'], passed['completion']['eligible']), (331, 331))
        reused=copy.deepcopy(package); ref=reused['golden_refs'][0]; reused['collections'][ref['collection']]['requests'][ref['utterance_id']-1]['band']='short'; seal(reused['collections'][ref['collection']]); reused['benchmark_refs'].append({'collection':ref['collection'],'utterance_id':ref['utterance_id'],'band':'short'})
        self.assertEqual(schema_only(seal(reused))['completion']['eligible'],331)
        failed=copy.deepcopy(package)
        for row in [r for r in failed['collections'][0]['results'] if r.get('cohort')=='controlled_cold'][:40]:
            row['fallback_chunks']=1; row['fallback_reason']='llm_unavailable'
        seal(failed['collections'][0]); report=schema_only(seal(failed))
        self.assertEqual(report['status'],'accuracy or completion failed'); self.assertTrue(report['golden']['accuracy_pass'])
        self.assertEqual((report['completion']['completed'],report['completion']['eligible']),(291,331))
        unconfirmed=copy.deepcopy(package)
        cold=next(r for r in unconfirmed['collections'][0]['results'] if r.get('cohort')=='actual_idle')
        cold['fallback_chunks']=1; cold['fallback_reason']='llm_unavailable'; cold['unload_confirmed']=None
        seal(unconfirmed['collections'][0]); report=schema_only(seal(unconfirmed))
        self.assertEqual(report['status'],'missing benchmark observations')
        self.assertEqual((report['completion']['completed'],report['completion']['eligible']),(330,331))
        bad=copy.deepcopy(package); bad['collections'][0]['results'][1]['text']='tampered'; self.assertFalse(schema_only(seal(bad))['reference_pass'])
        bad=copy.deepcopy(package); bad['decisions']['oq03']['warm_short_p95']['disposition']='optimize'; result=schema_only(seal(bad)); self.assertFalse(result['reference_pass']); self.assertEqual(result['status'],'optimization pending')
        bad=copy.deepcopy(package); del bad['decisions']['oq03']['warm_short_p95']; self.assertFalse(schema_only(seal(bad))['reference_pass'])
        bad=copy.deepcopy(package); bad['stage_faults']['results']['at34c']['rule_output'] += ' '
        seal(bad['stage_faults']); self.assertFalse(schema_only(seal(bad))['reference_pass'])
        bad=copy.deepcopy(package); bad['stage_faults']['results']['at34c']['input'] += ' '
        seal(bad['stage_faults']); self.assertFalse(schema_only(seal(bad))['reference_pass'])
        for change in ('drop', 'duplicate', 'unclassified'):
            bad=copy.deepcopy(package)
            if change=='drop': bad['benchmark_refs'].pop()
            elif change=='duplicate': bad['benchmark_refs'].append(bad['benchmark_refs'][0])
            else:
                del bad['collections'][0]['requests'][-1]['band']; seal(bad['collections'][0])
            self.assertFalse(schema_only(seal(bad))['reference_pass'])
        for fields in ({'status':'asr_timeout'}, {'stop_to_stage2_done_us':0}, {'stop_to_stage2_done_us':100001}):
            bad=copy.deepcopy(package); bad['collections'][0]['results'][1].update(fields); seal(bad['collections'][0])
            self.assertFalse(schema_only(seal(bad))['reference_pass'])
        bad=copy.deepcopy(package); result=bad['collections'][0]['results'][1]
        result['warm_observation']=copy.deepcopy(result['warm_observation']); result['warm_observation']['workers']['llm']['pid']=99
        seal(bad['collections'][0]); self.assertFalse(schema_only(seal(bad))['reference_pass'])

    def test_replayed_collections_are_rejected_even_when_resealed(self):
        package = synthetic_package()
        duplicate = copy.deepcopy(package['collections'][0])
        package['collections'].append(duplicate)
        with self.assertRaises(ValueError): harness.validate_unique_collections(package['collections'])
        self.assertFalse(schema_only(seal(package))['reference_pass'])
        duplicate['provenance']['profile'] = 'code'
        seal(duplicate)
        with self.assertRaises(ValueError): harness.validate_unique_collections(package['collections'])
        self.assertFalse(schema_only(seal(package))['reference_pass'])

    def test_accuracy_failure_retains_provisional_comparisons(self):
        package = synthetic_package()
        row = package['collections'][0]['results'][1]
        row['text'] = row['text'].replace('not ', '')
        seal(package['collections'][0])
        report = schema_only(seal(package))
        self.assertEqual(report['status'], 'accuracy or completion failed')
        self.assertEqual(report['comparisons']['warm_short_p95']['target'], 1750000)
        self.assertEqual(report['comparisons']['device_vram_sampled_peak_bytes']['target'], 3200000000)
        self.assertIn('timings', report)
        self.assertIn('memory', report)
        missed = copy.deepcopy(package)
        for sample in missed['collections'][0]['gpu_samples']:
            sample['device_bytes'] = 3200000001
        seal(missed['collections'][0])
        key = 'device_vram_sampled_peak_bytes'
        missed['decisions']['oq03'][key]['measurement_digest'] = harness.record_digest({'name': key, 'value': 3200000001})
        missed['decisions']['oq03'][key]['disposition'] = 'optimize'
        report = schema_only(seal(missed))
        self.assertFalse(report['comparisons'][key]['within_target'])
        self.assertIn(key, report['pending_optimization'])
        self.assertFalse(report['golden']['accuracy_pass'])

    def test_stream_idle_measurement_validates_held_processes_and_elapsed_time(self):
        package = synthetic_package()
        idle = package['idle_memory']
        memory = harness.validate_idle_memory(idle, package['namespace_baseline'], package['build'])
        self.assertEqual(memory, {'idle_daemon_rss_bytes': 30000000, 'idle_tree_rss_bytes': 90000000})
        for mutate in ('short', 'root', 'root_order', 'asr', 'llama', 'pid', 'socket', 'incomplete', 'prime'):
            bad = copy.deepcopy(idle)
            bad['after'] = copy.deepcopy(bad['after'])
            if mutate == 'short': bad['after']['monotonic_ns'] -= 1
            elif mutate == 'root': bad['after']['processes'][0]['start_ticks'] += 1
            elif mutate == 'root_order': bad['after']['processes'].reverse()
            elif mutate == 'asr': bad['after']['processes'][1]['start_ticks'] += 1
            elif mutate == 'llama': bad['after']['processes'].append(copy.deepcopy(bad['before']['processes'][2]))
            elif mutate == 'pid': bad['llama_pid_gone'] = False
            elif mutate == 'socket': bad['after']['sockets']['llm.sock'] = bad['before']['sockets']['llm.sock']
            elif mutate == 'incomplete': bad['after']['complete'] = False
            else: bad['prime']['status'] = 'failed'
            with self.assertRaises(ValueError, msg=mutate):
                harness.validate_idle_memory(seal(bad), package['namespace_baseline'], package['build'])
        report = schema_only(package)
        self.assertEqual(report['memory']['idle_daemon_rss_bytes'], 30000000)
        self.assertFalse(report['comparisons']['idle_daemon_rss_bytes']['within_target'])
        self.assertEqual(report['memory']['idle_tree_rss_bytes'], 90000000)
        boundary = copy.deepcopy(package)
        boundary['idle_memory']['after'] = copy.deepcopy(boundary['idle_memory']['after'])
        boundary['idle_memory']['after']['processes'][0]['rss_bytes'] = 29999999
        boundary['idle_memory']['after']['processes'][1]['rss_bytes'] = 120000001
        seal(boundary['idle_memory']); measured = schema_only(seal(boundary))
        self.assertTrue(measured['comparisons']['idle_daemon_rss_bytes']['within_target'])
        self.assertTrue(measured['comparisons']['idle_tree_rss_bytes']['within_target'])
        boundary['idle_memory']['after']['processes'][1]['rss_bytes'] += 1
        seal(boundary['idle_memory']); measured = schema_only(seal(boundary))
        self.assertFalse(measured['comparisons']['idle_tree_rss_bytes']['within_target'])
        missing = copy.deepcopy(package); del missing['idle_memory']
        report = schema_only(seal(missing))
        self.assertFalse(report['reference_pass'])
        self.assertIsNone(report['memory']['idle_tree_rss_bytes'])
        self.assertIsNone(report['comparisons']['idle_daemon_rss_bytes']['within_target'])
        self.assertIn('warm_short_p95', report['comparisons'])
        self.assertIn('active_tree_rss_sampled_peak_bytes', report['memory'])
        invalid = copy.deepcopy(package)
        invalid['idle_memory']['after']['complete'] = False
        seal(invalid['idle_memory']); report = schema_only(seal(invalid))
        self.assertFalse(report['reference_pass'])
        self.assertIsNone(report['memory']['idle_daemon_rss_bytes'])
        self.assertIsNone(report['comparisons']['idle_tree_rss_bytes']['within_target'])
        self.assertIn('warm_short_p95', report['comparisons'])

    def test_collection_rejects_distinct_but_overlapping_intervals(self):
        package = synthetic_package()
        collection = package['collections'][0]
        first, second = collection['results'][:2]
        second['pretrigger_monotonic_ns'] = first['pretrigger_monotonic_ns'] + 1000
        second['stop_monotonic_ns'] = second['pretrigger_monotonic_ns']
        second['terminal_monotonic_ns'] = second['stop_monotonic_ns'] + 100000000
        seal(collection)
        with mock.patch('harness.validate_cold_observation', return_value=True):
            with self.assertRaisesRegex(ValueError, 'overlapping paced'):
                harness._reference_collection(collection, package['namespace_baseline'], package['build'])
        self.assertFalse(schema_only(seal(package))['reference_pass'])

    def test_repeated_paced_timestamps_within_collection_are_rejected(self):
        package = synthetic_package()
        collection = package['collections'][0]
        first, second = collection['results'][1:3]
        self.assertNotEqual(first['utterance_id'], second['utterance_id'])
        for key in ('pretrigger_monotonic_ns', 'stop_monotonic_ns', 'terminal_monotonic_ns'):
            second[key] = first[key]
        seal(collection)
        with self.assertRaisesRegex(ValueError, 'duplicate paced observation'):
            harness.validate_unique_collections([collection])

    def test_shifted_collection_cannot_replay_paced_measurement(self):
        package = synthetic_package()
        duplicate = copy.deepcopy(package['collections'][0])
        duplicate['started_ns'] -= 1
        duplicate['finished_ns'] += 1
        duplicate['requests'][1]['id'] = 999999
        duplicate['results'][1]['utterance_id'] = 999999
        seal(duplicate)
        with self.assertRaises(ValueError):
            harness.validate_unique_collections([package['collections'][0], duplicate])

    def test_unresolved_owner_decisions_keep_measurements_visible(self):
        package = synthetic_package()
        package['decisions'] = {'oq01': None, 'oq03': {}}
        report = schema_only(seal(package))
        self.assertFalse(report['reference_pass'])
        self.assertEqual(report['status'], 'owner decisions pending')
        self.assertEqual(report['comparisons']['warm_short_p95']['target'], 1750000)
        self.assertIn('memory', report)
        self.assertIn('warm_short_p95', report['unresolved_dispositions'])

    def test_assembler_rejects_duplicate_collection_file(self):
        package = synthetic_package()
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp)
            def write(name, obj):
                path = root / name
                path.write_text(json.dumps(obj)); path.chmod(0o600)
                return str(path)
            build = write('build.json', package['build'])
            collection = write('collection.json', package['collections'][0])
            plan = write('plan.json', {'build': build, 'collections': [collection, collection]})
            with self.assertRaisesRegex(ValueError, 'duplicate collection'):
                assemble.assemble(SimpleNamespace(plan=plan, directory=root, output='out.json'))


    def test_dictation_timeouts_cannot_be_relabelled_as_command(self):
        package=synthetic_package(); collection=package['collections'][0]
        template_request=next(x for x in collection['requests'] if x.get('cohort')=='controlled_cold')
        template_result=next(x for x in collection['results'] if x.get('cohort')=='controlled_cold')
        for _ in range(40):
            ident=collection['requests'][-1]['id']+1
            request={**template_request,'id':ident,'band':'command','mode':'dictation'}
            result={**template_result,'utterance_id':ident,'mode':'dictation','status':'asr_timeout',
                    'stop_to_stage2_done_us':None,'total_chunks':0,'fallback_chunks':0,'fallback_reason':None}
            collection['requests'].append(request); collection['results'].append(result)
            package['benchmark_refs'].append({'collection':0,'utterance_id':ident,'band':'command'})
        seal(collection)
        self.assertFalse(schema_only(seal(package))['reference_pass'])
        reverse=synthetic_package(); ref=reverse['benchmark_refs'][0]; col=reverse['collections'][ref['collection']]
        col['requests'][ref['utterance_id']-1]['mode']='command'; col['results'][ref['utterance_id']-1]['mode']='command'
        seal(col); self.assertFalse(schema_only(seal(reverse))['reference_pass'])
