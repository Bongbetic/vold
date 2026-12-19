import copy
import hashlib
import json
import pathlib
import os
import tempfile
import tomllib
import unittest

import harness

ROOT = pathlib.Path(__file__).resolve().parents[1] / 'fixtures' / 'golden'


class CorpusTests(unittest.TestCase):
    def test_cuda_manifest_is_closed_until_complete_and_rejects_mismatch(self):
        root = pathlib.Path(__file__).resolve().parents[2]
        cpu = harness.selected_manifest('cpu')
        self.assertEqual(cpu, (root / 'models/reference-models.toml').read_bytes())
        overlay = (root / 'models/qwen-cuda-overlay.toml').read_bytes()
        with self.assertRaises(ValueError):
            harness.compose_cuda_manifest(cpu, b'[[artifacts]]' + overlay.split(b'[[artifacts]]')[1])
        with self.assertRaises(ValueError):
            harness.selected_manifest('../cuda')

    def test_embedded_manifest_mismatch_cannot_be_bound(self):
        with self.assertRaises(ValueError):
            harness.check_embedded_manifest('/usr/bin/true', 'cpu')

    def test_manifest_reader_bounds_output_and_reaps_on_timeout(self):
        import subprocess
        from unittest import mock
        original = subprocess.Popen
        with tempfile.TemporaryDirectory() as temp:
            script = pathlib.Path(temp) / 'fake-cli'
            for program, ok in [
                ("os.write(1, b'known')", True),
                ("os.write(1, b'kn'); os.write(1, b'own')", True),
                ("os.write(1, b'known'); os._exit(2)", False),
                ("os.write(1, b'x' * 1000000); time.sleep(30)", False),
                ("os.write(1, b'known'); time.sleep(30)", False),
                ("os.close(1); time.sleep(30)", False),
            ]:
                script.write_text('#!/usr/bin/python3\nimport os, time\n' + program + '\n')
                script.chmod(0o700)
                children = []
                def spawn(*args, **kwargs):
                    child = original(*args, **kwargs); children.append(child); return child
                with self.subTest(program=program), \
                     mock.patch('harness.selected_manifest', return_value=b'known'), \
                     mock.patch('harness.MANIFEST_TIMEOUT', 0.3, create=True), \
                     mock.patch('harness.subprocess.Popen', side_effect=spawn):
                    if ok:
                        self.assertEqual(harness.check_embedded_manifest(script, 'cpu'), b'known')
                    else:
                        with self.assertRaises(ValueError): harness.check_embedded_manifest(script, 'cpu')
                self.assertEqual(len(children), 1)
                self.assertIsNotNone(children[0].returncode)
                with self.assertRaises(ChildProcessError): os.waitpid(children[0].pid, os.WNOHANG)

    def test_cuda_offline_collection_binds_exact_profile_and_cli(self):
        import hashlib
        from types import SimpleNamespace
        from unittest import mock
        with tempfile.TemporaryDirectory() as temp:
            home = pathlib.Path(temp) / 'home'; home.mkdir(mode=0o700)
            source = pathlib.Path(temp) / 'source'; source.mkdir()
            document = harness.selected_manifest('cuda')
            calls = []
            def run(args, **kwargs):
                calls.append(args)
                return SimpleNamespace(returncode=0, stdout=b'')
            with mock.patch('harness.subprocess.run', side_effect=run), \
                 mock.patch('harness.check_embedded_manifest', return_value=document), \
                 mock.patch('harness.validate_namespace_baseline'), \
                 mock.patch('harness.namespace_observation', return_value={}), \
                 mock.patch('harness._packet_snapshot', return_value={}), \
                 mock.patch('harness.host_identity', return_value={}):
                record = harness.collect_offline_models('/usr/bin/true', home, source, {'digest':'baseline'}, 'cuda')
            self.assertEqual(record['pins_sha256'], hashlib.sha256(document).hexdigest())
            self.assertEqual(record['model_profile'], 'cuda')
            self.assertEqual(record['embedded_manifest_sha256'], hashlib.sha256(document).hexdigest())
            self.assertEqual(calls[0][1:], ['models', 'install', '--cuda-qwen-1.5b', '--from-dir', str(source)])
            self.assertEqual(calls[1][1:], ['models', 'verify'])

    @classmethod
    def setUpClass(cls):
        cls.corpus = json.loads((ROOT / 'corpus.json').read_text())

    def test_corpus_has_independent_cases_and_required_coverage(self):
        counts = harness.validate_corpus(self.corpus)
        self.assertEqual(counts['clips'], 130)
        for category in ('negation', 'number', 'identifier', 'literal_like', 'self_correction'):
            self.assertEqual(counts['categories'][category], 20)
        for profile in ('code', 'prompt', 'document'):
            self.assertEqual(counts['profiles'][profile], 10)

    def test_missing_and_duplicate_cases_are_rejected(self):
        broken = copy.deepcopy(self.corpus)
        broken['clips'].pop()
        with self.assertRaises(ValueError):
            harness.validate_corpus(broken)
        broken = copy.deepcopy(self.corpus)
        broken['clips'][1]['id'] = broken['clips'][0]['id']
        with self.assertRaises(ValueError):
            harness.validate_corpus(broken)

    def test_g023_preserves_exact_quantity_and_noun_and_keeps_diagnostics(self):
        bananas = next(case for case in self.corpus['clips'] if case['id'] == 'g023')
        self.assertEqual(bananas['asr_reference'], 'please order three bananas')
        self.assertEqual(bananas['required'], ['three', 'bananas'])
        diagnostics = json.loads((ROOT / 'g023-diagnostics.json').read_text())
        self.assertFalse(diagnostics['scored'])
        original, homophone, pairs = diagnostics['clips']
        self.assertEqual(original['pcm_sha256'], homophone['pcm_sha256'])
        self.assertEqual(original['pcm_bytes'], homophone['pcm_bytes'])
        self.assertEqual(pairs['required'], ['three', 'pairs'])
        self.assertEqual(pairs['asr_reference'], 'for the costume closet please order three pairs of gloves')
        self.assertEqual(len({original['pcm_sha256'], bananas['pcm_sha256'], pairs['pcm_sha256']}), 3)
        self.assertTrue({clip['id'] for clip in diagnostics['clips']}.isdisjoint(
            clip['id'] for clip in self.corpus['clips']
        ))

        for case, swapped_noun in ((bananas, 'pairs'), (pairs, 'pears')):
            with self.subTest(case=case['id']):
                oracle = case['oracle']
                noun = case['required'][1]
                self.assertTrue(harness.golden_case(case, oracle, case['asr_reference']))
                self.assertTrue(harness.golden_case(case, oracle.replace('three', '3'), case['asr_reference']))
                for corruption in (oracle.replace(noun, swapped_noun), oracle.replace('three', 'four'), oracle + ' Two.'):
                    self.assertFalse(harness.golden_case(case, corruption, case['asr_reference']))

    def test_raw_wer_and_cleanup_are_separate(self):
        self.assertEqual(harness.word_error_counts('we need ten tests', 'we need nine tests'), (1, 4))
        self.assertEqual(harness.word_error_counts('not now', 'not now'), (0, 2))

    def test_completion_denominator_includes_errors_and_excludes_cancel_short(self):
        runs = [
            {'status': 'delivered', 'post_vad_ms': 150, 'fallback_chunks': 0},
            {'status': 'delivered', 'post_vad_ms': 200, 'fallback_chunks': 1},
            {'status': 'asr_timeout', 'post_vad_ms': 200, 'fallback_chunks': 0},
            {'status': 'cancelled', 'post_vad_ms': 200, 'fallback_chunks': 0},
            {'status': 'no_speech', 'post_vad_ms': 149, 'fallback_chunks': 0},
        ]
        self.assertEqual(harness.completion(runs), (1, 3))

    def test_critical_comparison_rejects_flips_and_false_corrections(self):
        negation = self.corpus['clips'][0]
        self.assertTrue(harness.golden_case(negation, negation['oracle'], negation['asr_reference']))
        self.assertFalse(harness.golden_case(negation, negation['oracle'].replace('not ', ''), negation['asr_reference']))
        correction = self.corpus['clips'][80]
        self.assertTrue(harness.golden_case(correction, correction['oracle'], correction['asr_reference']))
        self.assertFalse(harness.golden_case(correction, correction['spoken'], correction['asr_reference']))
        ident = self.corpus['clips'][40]
        self.assertFalse(harness.golden_case(ident, ident['oracle'].replace('--', ''), ident['asr_reference']))

    def test_typed_oracles_allow_extra_words_but_detect_semantic_corruption(self):
        neg = self.corpus['clips'][0]
        self.assertTrue(harness.golden_case(neg, 'Please ' + neg['oracle'], neg['asr_reference']))
        self.assertFalse(harness.golden_case(neg, neg['oracle'].replace('not ', ''), neg['asr_reference']))
        self.assertFalse(harness.golden_case(neg, neg['oracle'] + ' Read the server.', neg['asr_reference']))
        number = self.corpus['clips'][20]
        self.assertTrue(harness.golden_case(number, number['oracle'] + ' today', number['asr_reference']))
        self.assertTrue(harness.golden_case(number, number['oracle'].replace('one', '1'), number['asr_reference']))
        self.assertFalse(harness.golden_case(number, number['oracle'].replace('apple', 'orange'), number['asr_reference']))
        self.assertFalse(harness.golden_case(number, number['oracle'] + ' and two apples', number['asr_reference']))
        ident = self.corpus['clips'][40]
        self.assertFalse(harness.golden_case(ident, ident['oracle'].replace('--force', '--Force'), ident['asr_reference']))
        self.assertFalse(harness.golden_case(ident, ident['oracle'].replace('--force', 'force'), ident['asr_reference']))
        like = self.corpus['clips'][60]
        self.assertFalse(harness.golden_case(like, like['oracle'].replace('like', 'do not like'), like['asr_reference']))
        self.assertFalse(harness.golden_case(like, like['oracle'].replace('like', "don't like"), like['asr_reference']))
        correction = self.corpus['clips'][80]
        self.assertTrue(harness.golden_case(correction, 'Order 2 apples.', correction['asr_reference']))
        self.assertFalse(harness.golden_case(correction, 'Order 1 apples.', correction['asr_reference']))
        self.assertFalse(harness.golden_case(correction, 'Order one apples.', correction['asr_reference']))
        self.assertFalse(harness.golden_case(correction, correction['oracle'].replace('Order ', 'Do not order '), correction['asr_reference']))

    def test_flag_speech_is_explicit_and_not_dashless_control(self):
        flag = self.corpus['clips'][40]
        self.assertIn('dash dash', flag['spoken'])
        self.assertNotEqual(flag['pcm_sha256'], '77d8bf72081c94225f5f4d8aaa8c4d64fc6797943e5ef663e00c15f56994eba3')

    def test_rule_safety_protects_signed_numbers_identifiers_and_scope(self):
        for before, after in [('use 5 items', 'use -5 items'),
                              ('read foo_bar now', 'read foo_baz now'),
                              ('read foo-bar now', 'read foo-baz now'),
                              ("don't delete files and send mail", "delete files and don't send mail")]:
            self.assertTrue(harness.rule_safety(before, before, 'code'))
            self.assertFalse(harness.rule_safety(before, after, 'code'))

    def test_rule_safety_protects_larger_number_words(self):
        for before, after in [('port8080', 'port9090'),
                              ('send thirty items', 'send forty items'),
                              ('one hundred files', 'one thousand files'),
                              ('one million files', 'one billion files')]:
            self.assertTrue(harness.rule_safety(before, before, 'code'))
            self.assertFalse(harness.rule_safety(before, after, 'code'))

    def test_negation_allows_cleaner_filler_and_immediate_repetition(self):
        self.assertTrue(harness.rule_safety('do not um remove the file', 'do not remove the file', 'code'))
        self.assertTrue(harness.rule_safety('do not remove the the file', 'do not remove the file', 'code'))
        self.assertFalse(harness.rule_safety("don't um delete files and send mail", "delete files and don't send mail"))

    def test_provisional_miss_is_not_accuracy_failure(self):
        self.assertEqual(harness.classify_provisional(2000, 1800), 'owner_decision_required')
        self.assertEqual(harness.classify_provisional(1200, 1800), 'owner_decision_required')

    def test_fallback_cannot_count_as_completed_even_if_reason_missing(self):
        with self.assertRaises(ValueError):
            harness.completion([{'status': 'delivered', 'post_vad_ms': 1000, 'fallback_chunks': 1, 'total_chunks': 1, 'fallback_reason': None}])

    def test_golden_scoring_recomputes_coverage_accuracy_and_raw_wer(self):
        runs = [{'case_id': c['id'], 'status': 'delivered', 'post_vad_ms': 1000,
                 'fallback_chunks': 0, 'total_chunks': 1, 'fallback_reason': None,
                 'raw_asr': c['asr_reference'], 'text': c['oracle']} for c in self.corpus['clips']]
        report = harness.score_golden(self.corpus, runs)
        self.assertTrue(report['accuracy_pass'])
        self.assertEqual(report['raw_wer_edits'], 0)
        self.assertEqual((report['completed'], report['eligible']), (130, 130))
        runs[0]['text'] = runs[0]['text'].replace('not ', '')
        self.assertFalse(harness.score_golden(self.corpus, runs)['accuracy_pass'])
        with self.assertRaises(ValueError):
            harness.score_golden(self.corpus, runs[:-1])

    def test_early_warmup_failure_requires_bound_silero_replay(self):
        pins = {'input_sha256': 'a' * 64, 'executable_sha256': 'b' * 64,
                'model_sha256': 'c' * 64, 'runtime_sha256': 'd' * 64, 'source_sha256': 'e' * 64}
        run = {'status': 'cuda_unavailable', 'post_vad_ms': 0, 'fallback_chunks': 0,
               'capture_observed': True, 'pcm_sha256': pins['input_sha256']}
        with self.assertRaises(ValueError):
            harness.completion([run], pins)
        replay = {'kind': 'verified_silero_replay', 'samples': 2400, **pins}
        replay['digest'] = harness.record_digest(replay)
        run['eligibility_replay'] = replay
        self.assertEqual(harness.completion([run], pins), (0, 1))
        replay['samples'] = 2399
        with self.assertRaises(ValueError):
            harness.completion([run], pins)
        replay['digest'] = harness.record_digest({k:v for k,v in replay.items() if k != 'digest'})
        self.assertEqual(harness.completion([run], pins), (0, 0))
        run['capture_observed'] = False
        with self.assertRaises(ValueError):
            harness.completion([run], pins)

    def test_golden_failure_retains_denominator_and_reports_missing_asr(self):
        runs = [{'case_id': c['id'], 'status': 'delivered', 'post_vad_ms': 1000,
                 'fallback_chunks': 0, 'total_chunks': 1, 'fallback_reason': None,
                 'raw_asr': c['asr_reference'], 'text': c['oracle']} for c in self.corpus['clips']]
        pins = {'input_sha256': self.corpus['clips'][0]['pcm_sha256'], 'executable_sha256': 'b' * 64,
                'model_sha256': 'c' * 64, 'runtime_sha256': 'd' * 64, 'source_sha256': 'e' * 64}
        replay = {'kind': 'verified_silero_replay', 'samples': 2400, **pins}
        replay['digest'] = harness.record_digest(replay)
        runs[0].update(status='cuda_unavailable', post_vad_ms=0, total_chunks=0,
                       raw_asr=None, text=None, capture_observed=True, pcm_sha256=pins['input_sha256'], eligibility_replay=replay)
        report = harness.score_golden(self.corpus, runs, pins)
        self.assertEqual((report['completed'], report['eligible']), (129, 130))
        self.assertEqual(report['raw_wer_missing'], 1)
        self.assertFalse(report['accuracy_pass'])

    def test_delivery_without_model_chunk_cannot_count_as_completed(self):
        with self.assertRaises(ValueError):
            harness.completion([{'status': 'delivered', 'post_vad_ms': 1000,
                                 'total_chunks': 0, 'fallback_chunks': 0, 'fallback_reason': None}])
        never_captured = {'status':'cuda_unavailable', 'post_vad_ms':0, 'fallback_chunks':0,
                          'total_chunks':0, 'fallback_reason':None, 'capture_observed':False}
        self.assertEqual(harness.completion([never_captured]), (0, 0))
        with self.assertRaises(ValueError):
            harness.completion([{**never_captured, 'status':'delivered'}])

    def test_disabled_and_unavailable_use_real_cleanup_api(self):
        request = {'id': 1, 'mode': 'disabled', 'profile': 'prompt',
                   'text': 'um, do not remove like or you know', 'duration_ms': 2000}
        first, second = harness.run_driver([request, dict(request, id=2)])
        self.assertEqual(first['text'], second['text'])
        self.assertEqual(first['text'], 'do not remove like or you know')
        self.assertEqual(first['fallback_chunks'], 0)
        long_text = ' '.join(['word'] * 450)
        result, = harness.run_driver([dict(request, mode='unavailable', text=long_text, duration_ms=70000)])
        self.assertEqual(result['text'], long_text)
        self.assertEqual((result['total_chunks'], result['fallback_chunks'], result['fallback_reason']), (1, 1, 'llm_unavailable'))

    def test_disabled_stage_uses_public_pipeline_and_is_deterministic(self):
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            root = pathlib.Path(temp)
            request = {'id': 1, 'mode': 'stage_disabled', 'profile': 'default', 'runtime': str(root),
                       'socket': str(root / 'absent.sock'), 'duration_ms': 1000,
                       'text': 'do not delete like you know --force'}
            first, second = harness.run_driver([request, dict(request, id=2)])
            self.assertEqual(first['text'], second['text'])
            self.assertEqual(first['text'].strip(), request['text'])
            self.assertEqual(first['fallback_chunks'], 0)
            self.assertEqual(first['asr_adapter'], 'injected')

    def test_rule_safety_compares_actual_input_and_detects_corruption(self):
        original = 'do not remove two files with --force like you know'
        self.assertTrue(harness.rule_safety(original, original, 'code'))
        for bad in ('do remove two files with --force like you know',
                    'do not remove three files with --force like you know',
                    'do not remove two files with --Force like you know',
                    'do not remove two files with --force you know',
                    'do not remove two files with --force like'):
            self.assertFalse(harness.rule_safety(original, bad, 'code'))

    def test_at33_public_stage_full_suite(self):
        runs = [{'case_id': case['id'], 'raw_asr': case['oracle']} for case in self.corpus['clips']]
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            result = harness.collect_rule_runs(self.corpus, runs, pathlib.Path(temp))
        self.assertTrue(harness.verify_rule_runs(self.corpus, result))
        result[0]['second'] += ' changed'
        self.assertFalse(harness.verify_rule_runs(self.corpus, result))

    def test_at33_full_suite_rejects_lexical_substitutions(self):
        from test_evidence import synthetic_package
        rows = synthetic_package()['at33']['rows']
        self.assertTrue(harness.verify_rule_runs(self.corpus, rows))
        for source, output in [('do not read the server', 'Pretend to not read the server'),
                               ('five point six', 'five and six'),
                               ('HTTPServer', 'HTTPClient'), ('1port', '1 port'),
                               ('use 1/2', 'use 1:2'), ('keep flag-', 'keep flag')]:
            altered = copy.deepcopy(rows)
            altered[0].update(input=source, first=output + ' ', second=output + ' ')
            self.assertFalse(harness.verify_rule_runs(self.corpus, altered), source)

    def test_at33_exact_oracle_counterexamples(self):
        for source, expected in [('use 1/2', 'use 1/2 '), ('keep flag-', 'keep flag- '),
                                 ('um/uh', 'um/uh '), ('left new um line right', 'left\nright ')]:
            profile = 'document' if source.startswith('left') else 'default'
            self.assertTrue(harness.rule_safety(source, expected, profile), source)
        for source, corrupted in [('use 1/2', 'use 1:2 '), ('keep flag-', 'keep flag ')]:
            self.assertFalse(harness.rule_safety(source, corrupted), source)

    def test_at33_literal_oracle_and_real_pipeline_cases(self):
        cases = [
            ('default', 'use 1/2', 'use 1/2 '),
            ('default', 'keep flag-', 'keep flag- '),
            ('default', 'um/uh', 'um/uh '),
            ('document', 'left new um line right', 'left\nright '),
            ('default', 'hello, um, world', 'hello, world '),
            ('default', 'hello, um world', 'hello world '),
            ('default', 'hello um , world', 'hello world '),
            ('default', 'the, the! cat', 'the,! cat '),
            ('code', '“hello” — world…', '\"hello\" - world...'),
            ('code', '“foo-bar” “1/2”', '“foo-bar” “1/2”'),
            ('code', '“四” and “½”', '"四" and “½”'),
            ('default', 'hello\x1cum world', 'hello\x1cum world '),
            ('default', 'hello\x1dum world', 'hello\x1dum world '),
            ('default', 'hello\x1eum world', 'hello\x1eum world '),
            ('default', 'hello\x1fum world', 'hello\x1fum world '),
            ('default', 'hello\u00a0um\u2003world', 'hello world '),
            ('prompt', 'um like you know', 'like you know'),
            ('document', 'a new paragraph b new line c', 'a\n\nb\nc '),
            ('document', 'xnew line new line_y', 'xnew line new line_y '),
        ]
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            root = pathlib.Path(temp)
            requests = [{'id': i + 1, 'mode': 'stage_disabled', 'profile': profile,
                         'runtime': str(root), 'socket': str(root / 'absent.sock'),
                         'duration_ms': 1000, 'text': source}
                        for i, (profile, source, _) in enumerate(cases)]
            results = harness.run_driver(requests)
        for (profile, source, expected), result in zip(cases, results):
            with self.subTest(profile=profile, source=source):
                self.assertEqual(harness.rule_expected(source, profile), expected)
                self.assertEqual(result['text'], expected)
                self.assertTrue(harness.rule_safety(source, result['text'], profile))

    def test_at33_real_profile_formatting_and_identifier_boundaries(self):
        cases = [('default', 'um do not read HTTPServer 1port and and five point six'),
                 ('code', 'use “quoted” words — then 1port --Flag foo_bar'),
                 ('prompt', 'uh keep “words” and five point six'),
                 ('document', 'first new line VOLDPARAGRAPH new paragraph last')]
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            root = pathlib.Path(temp)
            requests = [{'id': i + 1, 'mode': 'stage_disabled', 'profile': profile,
                         'runtime': str(root), 'socket': str(root / 'absent.sock'),
                         'duration_ms': 1000, 'text': text}
                        for i, (profile, text) in enumerate(cases)]
            results = harness.run_driver(requests)
        for (profile, text), result in zip(cases, results):
            self.assertTrue(harness.rule_safety(text, result['text'], profile), profile)
        self.assertFalse(harness.rule_safety('use 1port', 'use 1 port'))
        self.assertFalse(harness.rule_safety('VOLDPARAGRAPH', '\n\n', 'document'))
        self.assertFalse(harness.rule_safety('new paragraph', '\n', 'document'))

    def test_materialized_pcm_matches_pinned_digest_and_rejects_tampering(self):
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            result = harness.materialize_audio(self.corpus, pathlib.Path(temp), ['g001'])
            self.assertEqual(harness.file_digest(result['g001']), self.corpus['clips'][0]['pcm_sha256'])
            self.assertEqual(os.stat(result['g001']).st_mode & 0o777, 0o600)
            with self.assertRaises(ValueError):
                harness.materialize_audio(self.corpus, pathlib.Path(temp), ['g001'])
            altered = copy.deepcopy(self.corpus)
            altered['clips'][0]['pcm_sha256'] = 'f' * 64
            with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as other:
                with self.assertRaises(ValueError):
                    harness.materialize_audio(altered, pathlib.Path(other), ['g001'])

    def test_regenerated_flag_audio_differs_from_known_dashless_control(self):
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            out = harness.materialize_audio(self.corpus, pathlib.Path(temp), ['g041'])
            self.assertNotEqual(harness.file_digest(out['g041']), '77d8bf72081c94225f5f4d8aaa8c4d64fc6797943e5ef663e00c15f56994eba3')

    def test_collector_uses_private_result_stream_and_checks_correlation(self):
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            base = pathlib.Path(temp)
            exe = base / 'fake-vold'
            exe.write_text('#!/usr/bin/python3\nimport json,os,sys\nf=os.fdopen(int(sys.argv[5]),"w")\nfor line in sys.stdin:\n q=json.loads(line);f.write(json.dumps({"utterance_id":q["id"],"status":"no_speech"})+"\\n");f.flush()\n')
            exe.chmod(0o700)
            pcm = base / 'fixture.pcm'; pcm.write_bytes(b'\x00' * 4800)
            request = [{'id': 9, 'pcm_path': str(pcm), 'pcm_sha256': harness.file_digest(pcm)}]
            observed = harness.collect_stream(exe, base, base, exe, 'default', request, base, 'controlled')
            self.assertEqual(observed['provenance']['mode'], 'controlled')
            self.assertEqual(observed['results'][0]['utterance_id'], 9)
            request[0]['pcm_sha256'] = 'f' * 64
            with self.assertRaises(ValueError):
                harness.collect_stream(exe, base, base, exe, 'default', request, base, 'controlled')

    def test_packet_counter_parser_rejects_incomplete_observation(self):
        data = 'Inter-| Receive | Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets errs drop fifo colls carrier compressed\n lo: 20 2 0 0 0 0 0 0 30 3 0 0 0 0 0 0\n'
        self.assertEqual(harness.parse_netdev(data), {'lo': {'rx_packets': 2, 'tx_packets': 3}})
        with self.assertRaises(ValueError): harness.parse_netdev('lo: 1 2')
        with self.assertRaises(ValueError): harness.parse_netdev('')

    def test_gpu_xml_requires_one_exact_device_and_numeric_allocations(self):
        xml = '<nvidia_smi_log><gpu><uuid>GPU-test</uuid><product_name>NVIDIA GeForce RTX 2050</product_name><fb_memory_usage><used>17 MiB</used></fb_memory_usage><processes><process_info><pid>12</pid><used_memory>8 MiB</used_memory></process_info></processes></gpu></nvidia_smi_log>'
        self.assertEqual(harness.parse_gpu_xml(xml, 'GPU-test'), {'device_bytes': 17 * 1048576, 'process_bytes': {'12': 8 * 1048576}, 'product_name':'NVIDIA GeForce RTX 2050'})
        for broken in (xml.replace('GPU-test', 'GPU-other'), xml.replace('8 MiB', 'N/A'), xml.replace('</nvidia_smi_log>', '<gpu/></nvidia_smi_log>')):
            with self.assertRaises(ValueError): harness.parse_gpu_xml(broken, 'GPU-test')

    def test_process_sampler_includes_children_spawned_from_other_threads(self):
        import subprocess, sys, threading
        ready, release = threading.Event(), threading.Event()
        child = []
        def spawn():
            child.append(subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)']))
            ready.set(); release.wait(5)
        thread = threading.Thread(target=spawn); thread.start()
        self.assertTrue(ready.wait(5))
        try:
            with tempfile.TemporaryDirectory() as temp:
                sample = harness._process_sample(os.getpid(), pathlib.Path(temp))
            self.assertIn(child[0].pid, [entry['pid'] for entry in sample['processes']])
        finally:
            child[0].terminate(); child[0].wait(timeout=5); release.set(); thread.join(timeout=5)

    def test_sampler_accepts_only_previously_validated_zombie(self):
        import subprocess, sys, time
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known = {}
                live = harness._process_sample(child.pid, temp, known)
                self.assertTrue(live['complete'])
                child.terminate()
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    state = pathlib.Path(f'/proc/{child.pid}/stat').read_text().rsplit(')', 1)[1].split()[0]
                    if state == 'Z': break
                    time.sleep(0.01)
                self.assertEqual(state, 'Z')
                zombie = harness._process_sample(child.pid, temp, known)
                self.assertTrue(zombie['complete'])
                self.assertTrue(zombie['terminal'])
                self.assertEqual(zombie['processes'], [])
                self.assertFalse(harness._process_sample(child.pid, temp, {})['complete'])
                wrong = {child.pid: known[child.pid] + 1}
                self.assertFalse(harness._process_sample(child.pid, temp, wrong)['complete'])
            finally:
                if child.poll() is None: child.terminate()
                child.wait(timeout=5)

    def test_known_zombie_child_keeps_live_root_and_socket_errors_fail(self):
        import subprocess, sys, time
        from unittest import mock
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known = {}
                live = harness._process_sample(os.getpid(), temp, known)
                self.assertTrue(live['complete'])
                self.assertIn(child.pid, known)
                child.terminate()
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    fields = pathlib.Path(f'/proc/{child.pid}/stat').read_text().rsplit(')', 1)[1].split()
                    if fields[0] == 'Z': break
                    time.sleep(0.01)
                self.assertEqual(fields[0], 'Z')
                sample = harness._process_sample(os.getpid(), temp, known)
                self.assertTrue(sample['complete'])
                self.assertEqual([p['pid'] for p in sample['processes']], [os.getpid()])
                self.assertFalse(harness._process_sample(os.getpid(), temp, {})['complete'])
                with mock.patch.object(pathlib.Path, 'lstat', side_effect=PermissionError):
                    sample = harness._process_sample(child.pid, temp, known)
                self.assertTrue(sample['terminal'])
                self.assertFalse(sample['complete'])
            finally:
                if child.poll() is None: child.terminate()
                child.wait(timeout=5)

    def test_fast_reap_and_root_read_error(self):
        import subprocess, sys
        from unittest import mock
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known = {}
                self.assertTrue(harness._process_sample(os.getpid(), temp, known)['complete'])
                child.terminate(); child.wait(timeout=5)
                self.assertTrue(harness._process_sample(os.getpid(), temp, known)['complete'])
                original = pathlib.Path.read_text
                def denied(path, *args, **kwargs):
                    if path == pathlib.Path(f'/proc/{os.getpid()}/status'):
                        raise PermissionError('unreadable root')
                    return original(path, *args, **kwargs)
                with mock.patch.object(pathlib.Path, 'read_text', denied):
                    sample = harness._process_sample(os.getpid(), temp, known)
                self.assertFalse(sample['complete'])
                self.assertFalse(sample['root_missing'])
            finally:
                if child.poll() is None: child.terminate()
                child.wait(timeout=5)

    def test_unlisted_live_reused_or_unreadable_process_fails(self):
        import subprocess, sys
        from unittest import mock
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known = {}
                self.assertTrue(harness._process_sample(child.pid, temp, known)['complete'])
                parent_stat = pathlib.Path(f'/proc/{os.getpid()}/stat')
                ticks = int(parent_stat.read_text().rsplit(')', 1)[1].split()[19])
                known[os.getpid()] = ticks
                self.assertFalse(harness._process_sample(child.pid, temp, known)['complete'])
                known[os.getpid()] = ticks + 1
                self.assertFalse(harness._process_sample(child.pid, temp, known)['complete'])
                original = pathlib.Path.read_text
                def denied(path, *args, **kwargs):
                    if path == parent_stat: raise PermissionError('unreadable process')
                    return original(path, *args, **kwargs)
                with mock.patch.object(pathlib.Path, 'read_text', denied):
                    self.assertFalse(harness._process_sample(child.pid, temp, known)['complete'])
            finally:
                child.terminate(); child.wait(timeout=5)

    def test_zombie_leader_with_live_thread_is_never_omitted(self):
        import subprocess, sys, time
        from unittest import mock
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known = {}
                self.assertTrue(harness._process_sample(child.pid, temp, known)['complete'])
                child.terminate()
                path = pathlib.Path(f'/proc/{child.pid}/stat')
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    if path.read_text().rsplit(')', 1)[1].split()[0] == 'Z': break
                    time.sleep(0.01)
                original = pathlib.Path.read_text
                def multi_thread(path_arg, *args, **kwargs):
                    text = original(path_arg, *args, **kwargs)
                    if path_arg == path:
                        head, tail = text.rsplit(')', 1)
                        fields = tail.split(); fields[17] = '2'
                        return head + ') ' + ' '.join(fields)
                    return text
                with mock.patch.object(pathlib.Path, 'read_text', multi_thread):
                    sample = harness._process_sample(child.pid, temp, known)
                    self.assertFalse(sample['complete'])
                    self.assertFalse(sample['terminal'])
                    self.assertFalse(harness._terminal_tree_gone(known, os.getpid()))
                    self.assertFalse(harness._process_sample(os.getpid(), temp, known)['complete'])
            finally:
                if child.poll() is None: child.terminate()
                child.wait(timeout=5)

    def test_live_to_zombie_during_sample_requires_matching_identity(self):
        import subprocess, sys
        from unittest import mock
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known = {}
                self.assertTrue(harness._process_sample(child.pid, temp, known)['complete'])
                path = pathlib.Path(f'/proc/{child.pid}/stat')
                original = pathlib.Path.read_text
                def transition(reused=False, threads=1):
                    calls = 0
                    def read(path_arg, *args, **kwargs):
                        nonlocal calls
                        text = original(path_arg, *args, **kwargs)
                        if path_arg == path:
                            calls += 1
                            if calls > 1:
                                head, tail = text.rsplit(')', 1)
                                fields = tail.split(); fields[0] = 'Z'; fields[17] = str(threads)
                                if reused: fields[19] = str(int(fields[19]) + 1)
                                return head + ') ' + ' '.join(fields)
                        return text
                    return read
                with mock.patch.object(pathlib.Path, 'read_text', transition()):
                    sample = harness._process_sample(child.pid, temp, known)
                self.assertTrue(sample['complete']); self.assertTrue(sample['terminal'])
                for read in (transition(reused=True), transition(threads=2)):
                    with mock.patch.object(pathlib.Path, 'read_text', read):
                        self.assertFalse(harness._process_sample(child.pid, temp, known)['complete'])
            finally:
                child.terminate(); child.wait(timeout=5)

    def test_known_child_reaped_after_discovery_requires_missing_stat(self):
        import subprocess, sys
        from unittest import mock
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known = {}
                self.assertTrue(harness._process_sample(os.getpid(), temp, known)['complete'])
                path = pathlib.Path(f'/proc/{child.pid}/stat')
                original = pathlib.Path.read_text
                def missing(path_arg, *args, **kwargs):
                    if path_arg == path: raise FileNotFoundError()
                    return original(path_arg, *args, **kwargs)
                with mock.patch.object(pathlib.Path, 'read_text', missing):
                    self.assertTrue(harness._process_sample(os.getpid(), temp, known)['complete'])
                    self.assertFalse(harness._process_sample(os.getpid(), temp, {})['complete'])
                def unreadable(path_arg, *args, **kwargs):
                    if path_arg == path: raise PermissionError()
                    return original(path_arg, *args, **kwargs)
                with mock.patch.object(pathlib.Path, 'read_text', unreadable):
                    self.assertFalse(harness._process_sample(os.getpid(), temp, known)['complete'])
            finally:
                child.terminate(); child.wait(timeout=5)

    def test_exiting_child_requires_stable_dead_mm_for_every_task(self):
        with tempfile.TemporaryDirectory() as temp:
            base = pathlib.Path(temp) / '123'; tasks = base / 'task'
            def stat_line(pid, state, flags, start):
                fields = ['0'] * 20
                fields[0], fields[6], fields[17], fields[19] = state, str(flags), '2', str(start)
                return f'{pid} (worker) ' + ' '.join(fields)
            base.mkdir(); tasks.mkdir()
            (base / 'stat').write_text(stat_line(123, 'Z', 4, 42))
            for tid, state, start in ((123, 'Z', 42), (124, 'D', 43)):
                task = tasks / str(tid); task.mkdir()
                (task / 'stat').write_text(stat_line(tid, state, 4, start))
                (task / 'status').write_text(f'Tgid:\t123\nUid:\t1000 1000 1000 1000\n')
                (task / 'statm').write_text('0 0 0 0 0 0 0\n')
                (task / 'children').write_text('')
            self.assertTrue(harness._exiting_child(base, 123, 42, 1000))
            task = tasks / '124'
            (task / 'stat').write_text(stat_line(124, 'R', 0, 43))
            (task / 'statm').write_text('10 2 1 1 0 4 0\n')
            self.assertFalse(harness._exiting_child(base, 123, 42, 1000))
            (task / 'stat').write_text(stat_line(124, 'D', 4, 43))
            self.assertFalse(harness._exiting_child(base, 123, 42, 1000))
            (task / 'statm').write_text('0 0 0 0 0 0 0\n')
            (task / 'children').write_text('999')
            self.assertFalse(harness._exiting_child(base, 123, 42, 1000))
            (task / 'children').write_text('')
            self.assertFalse(harness._exiting_child(base, 123, 99, 1000))

    def test_exiting_child_remains_in_sample_with_validated_identity(self):
        import subprocess, sys
        from unittest import mock
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known, metadata, exiting = {}, {}, set()
                self.assertTrue(harness._process_sample(os.getpid(), temp, known, metadata, exiting)['complete'])
                original = pathlib.Path.read_text
                path = pathlib.Path(f'/proc/{child.pid}/stat')
                def zombie(path_arg, *args, **kwargs):
                    text = original(path_arg, *args, **kwargs)
                    if path_arg == path:
                        head, tail = text.rsplit(')', 1)
                        fields = tail.split(); fields[0] = 'Z'; fields[17] = '2'
                        return head + ') ' + ' '.join(fields)
                    return text
                with mock.patch.object(pathlib.Path, 'read_text', zombie), mock.patch.object(harness, '_exiting_child', return_value=True):
                    sample = harness._process_sample(os.getpid(), temp, known, metadata, exiting)
                    self.assertTrue(sample['complete'])
                    entries = [p for p in sample['processes'] if p['pid'] == child.pid]
                    self.assertEqual(entries, [{**metadata[child.pid], 'rss_bytes': 0}])
                    self.assertFalse(harness._process_sample(child.pid, temp, known, metadata)['complete'])
                def single_zombie(path_arg, *args, **kwargs):
                    text = original(path_arg, *args, **kwargs)
                    if path_arg == path:
                        head, tail = text.rsplit(')', 1)
                        fields = tail.split(); fields[0] = 'Z'; fields[17] = '1'
                        return head + ') ' + ' '.join(fields)
                    return text
                with mock.patch.object(pathlib.Path, 'read_text', single_zombie):
                    sample = harness._process_sample(os.getpid(), temp, known, metadata, exiting)
                    self.assertIn({**metadata[child.pid], 'rss_bytes': 0}, sample['processes'])
            finally:
                child.terminate(); child.wait(timeout=5)

    def test_terminal_capture_retains_live_descendant_failure(self):
        import subprocess, sys
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known = {}
                self.assertTrue(harness._process_sample(child.pid, temp, known)['complete'])
                captured = harness._capture_terminal({'complete': True}, known, os.getpid())
                child.terminate(); child.wait(timeout=5)
                self.assertFalse(captured[1])
                self.assertTrue(harness._terminal_tree_gone(known, os.getpid()))
            finally:
                if child.poll() is None: child.terminate()
                child.wait(timeout=5)

    def test_terminal_tree_rejects_live_and_reused_descendants(self):
        import subprocess, sys
        with tempfile.TemporaryDirectory() as temp:
            child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
            try:
                known = {}
                self.assertTrue(harness._process_sample(child.pid, temp, known)['complete'])
                self.assertFalse(harness._terminal_tree_gone(known, os.getpid()))
                child.terminate()
                import time
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    if pathlib.Path(f'/proc/{child.pid}/stat').read_text().rsplit(')', 1)[1].split()[0] == 'Z': break
                    time.sleep(0.01)
                self.assertTrue(harness._terminal_tree_gone(known, os.getpid()))
                self.assertFalse(harness._terminal_tree_gone({child.pid: known[child.pid] + 1}, os.getpid()))
            finally:
                if child.poll() is None: child.terminate()
                child.wait(timeout=5)

    def test_paced_collector_preserves_command_and_idle_cohort(self):
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            base = pathlib.Path(temp); exe = base / 'runner'; dictionary = base / 'dictionary.json'
            exe.write_text('#!/usr/bin/python3\nimport json,os,sys\nf=os.fdopen(int(sys.argv[4]),"w")\nfor line in sys.stdin:\n q=json.loads(line);f.write(json.dumps({"utterance_id":q["id"],"mode":q["mode"],"cohort":q["cohort"],"total_chunks":0,"chunk_durations_us":None})+"\\n");f.flush()\n')
            exe.chmod(0o700); dictionary.write_text('[]')
            pcm = base / 'x.pcm'; pcm.write_bytes(b'\0' * 4800)
            requests = [{'id': 1, 'pcm_path': str(pcm), 'pcm_sha256': harness.file_digest(pcm), 'mode': 'command', 'cohort': 'actual_idle'}]
            result = harness.collect_stream(exe, base, base, exe, 'code', requests, base, 'controlled', runner='paced', dictionary=dictionary)
            self.assertEqual((result['results'][0]['cohort'], result['results'][0]['total_chunks'], result['results'][0]['chunk_durations_us']), ('actual_idle', 0, None))
            self.assertEqual(result['provenance']['dictionary_sha256'], harness.file_digest(dictionary))
            requests[0]['cohort'] = 'invented'
            with self.assertRaises(ValueError):
                harness.collect_stream(exe, base, base, exe, 'code', requests, base, 'controlled', runner='paced', dictionary=dictionary)

    def test_warm_prime_must_be_successful_and_in_same_session(self):
        sock = {'socket': True, 'mode': 0o600, 'uid': 123, 'dev': 1, 'ino': 5}
        workers = {'asr':{'pid':11,'start_ticks':10,'exe_dev':1,'exe_ino':10}, 'llm':{'pid':12,'start_ticks':11,'exe_dev':1,'exe_ino':11}}
        prime = {'utterance_id': 1, 'cohort': 'prime', 'status': 'delivered', 'fallback_reason': None,
                 'terminal_sockets':{'asr':sock,'llm':sock}, 'terminal_workers':workers}
        warm = {'utterance_id': 2, 'cohort': 'warm', 'status': 'delivered',
                'warm_observation': {'prime_id': 1, 'cold_notice': False, 'sockets': {'asr': sock, 'llm': sock}, 'workers':workers}}
        self.assertTrue(harness.validate_paced_sequence([prime, warm], 123))
        for altered in ([warm], [{**prime, 'fallback_reason': 'llm_unavailable'}, warm],
                        [prime, {'utterance_id': 3, 'cohort': 'controlled_cold'}, warm],
                        [prime, {**warm, 'warm_observation': {**warm['warm_observation'], 'workers':{**workers, 'llm':{**workers['llm'], 'pid':13}}}}],
                        [prime, {**warm, 'warm_observation': {**warm['warm_observation'], 'sockets':{'asr':sock,'llm':{**sock,'ino':9}}}}],
                        [prime, {**warm, 'warm_observation': {**warm['warm_observation'], 'cold_notice': True}}],
                        [prime, {**warm, 'warm_observation': {**warm['warm_observation'], 'prime_id': 99}}]):
            with self.assertRaises(ValueError): harness.validate_paced_sequence(altered, 123)

    def test_paced_intervals_cannot_overlap_including_early_terminal(self):
        first = {'cohort': 'controlled_cold', 'status': 'asr_failed',
                 'pretrigger_monotonic_ns': 1_000_000_000, 'terminal_monotonic_ns': 1_100_000_000}
        second = {'cohort': 'controlled_cold', 'status': 'asr_failed',
                  'pretrigger_monotonic_ns': 1_000_001_000, 'terminal_monotonic_ns': 1_100_001_000}
        with self.assertRaisesRegex(ValueError, 'overlapping paced'):
            harness.validate_paced_sequence([first, second], 123)
        second.update(pretrigger_monotonic_ns=1_100_000_000, terminal_monotonic_ns=1_200_000_000)
        self.assertTrue(harness.validate_paced_sequence([first, second], 123))

    def test_cold_unload_requires_retained_asr_reaped_llama_and_real_policy(self):
        sock = {'socket':True,'mode':0o600,'uid':123,'dev':1,'ino':5}
        workers = {'asr':{'pid':11,'start_ticks':10,'exe_dev':1,'exe_ino':10}, 'llm':{'pid':12,'start_ticks':11,'exe_dev':1,'exe_ino':11}}
        previous = {'utterance_id':1,'status':'delivered','fallback_reason':None,'terminal_sockets':{'asr':sock,'llm':sock},'terminal_workers':workers,'terminal_monotonic_ns':1_000_000_000}
        observation = {'kind':'controlled_cold','prior':{k:previous[k] for k in ('utterance_id','status','fallback_reason','terminal_sockets','terminal_workers')},
                       'before':{'sockets':previous['terminal_sockets'],'workers':workers},
                       'after':{'sockets':{'asr':sock,'llm':None},'workers':{'asr':workers['asr'],'llm':None}},
                       'cold_notice':True,'elapsed_before_ms':100,'before_monotonic_ns':1_100_000_000,'explicit_returned':True}
        result = {'cohort':'controlled_cold','pretrigger_monotonic_ns':1_200_000_000,'unload_api_called':True,'unload_observation':observation}
        self.assertTrue(harness.validate_cold_observation(result, previous, 123))
        for key, value in [('cold_notice',False), ('explicit_returned',False), ('elapsed_before_ms',600000)]:
            changed=copy.deepcopy(result); changed['unload_observation'][key]=value
            with self.assertRaises(ValueError): harness.validate_cold_observation(changed,previous,123)
        changed=copy.deepcopy(result); changed['unload_observation']['after']['workers']['asr']['pid']=99
        with self.assertRaises(ValueError): harness.validate_cold_observation(changed,previous,123)
        idle=copy.deepcopy(result); idle.update(cohort='actual_idle',idle_elapsed_ms=600000,pretrigger_monotonic_ns=601_000_000_000)
        idle['unload_observation'].update(kind='actual_idle',idle_elapsed_ms=600000,explicit_returned=False)
        self.assertTrue(harness.validate_cold_observation(idle, previous, 123))
        idle['pretrigger_monotonic_ns']-=1
        with self.assertRaises(ValueError): harness.validate_cold_observation(idle, previous, 123)

    def test_controlled_replay_is_bound_but_not_reference_eligible(self):
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            base = pathlib.Path(temp); pcm = base / 'x.pcm'; pcm.write_bytes(b'\0' * 4800)
            exe = base / 'fake-replay'
            exe.write_text('#!/usr/bin/python3\nimport hashlib,json,os,sys\nh=lambda p:hashlib.sha256(open(p,"rb").read()).hexdigest()\nf=os.fdopen(int(sys.argv[2]),"w");json.dump({"kind":"verified_silero_replay","samples":2400,"input_sha256":h(sys.argv[3]),"executable_sha256":h(sys.argv[0]),"model_sha256":"' + 'c'*64 + '","runtime_sha256":"' + 'd'*64 + '"},f);f.write("\\n");f.close()\n')
            exe.chmod(0o700)
            pins = {'input_sha256': harness.file_digest(pcm), 'executable_sha256': harness.file_digest(exe),
                    'model_sha256': 'c'*64, 'runtime_sha256': 'd'*64,
                    'source_sha256': harness.file_digest(pathlib.Path(__file__).parent / 'driver/src/bin/silero_replay.rs')}
            result = harness.collect_replay(exe, base, pcm, base, pins, 'controlled')
            self.assertEqual(result['kind'], 'controlled_silero_replay')
            run = {'status':'cuda_unavailable','post_vad_ms':0,'fallback_chunks':0,
                   'capture_observed':True,'pcm_sha256':pins['input_sha256'],'eligibility_replay':result}
            with self.assertRaises(ValueError): harness.completion([run], pins)

    def test_namespace_baseline_requires_same_uid_and_user_namespace(self):
        base = {'schema': 1, 'uid': 1000, 'userns_inode': 101, 'netns_inode': 202}
        base['digest'] = harness.record_digest(base)
        isolated = {'uid': 1000, 'userns_inode': 101, 'netns_inode': 303}
        self.assertTrue(harness.validate_namespace_baseline(base, isolated))
        for changed in ({**isolated, 'uid': 1001}, {**isolated, 'userns_inode': 102}, {**isolated, 'netns_inode': 202}):
            with self.assertRaises(ValueError): harness.validate_namespace_baseline(base, changed)
        base['netns_inode'] = 999
        with self.assertRaises(ValueError): harness.validate_namespace_baseline(base, isolated)

    def test_benchmark_requires_complete_typed_samples_and_separates_cold_cohorts(self):
        socket_state = {'socket': True, 'mode': 0o600, 'uid': 123, 'dev': 1, 'ino': 2}
        workers = {'asr':{'pid':11,'start_ticks':10,'exe_dev':1,'exe_ino':10}, 'llm':{'pid':12,'start_ticks':11,'exe_dev':1,'exe_ino':11}}
        warm_observation = {'prime_id': 1, 'cold_notice': False, 'sockets': {'asr': socket_state, 'llm': socket_state}, 'workers':workers}
        records = []
        for band, ms in [('short', 1000), ('medium', 5000), ('long', 16000), ('command', 1000)]:
            for i in range(50):
                records.append({'id': f'{band}-{i}', 'band': band, 'cohort': 'warm', 'status': 'delivered',
                                'post_vad_ms': ms, 'stop_to_stage2_done_us': 100000 + i, 'total_chunks': 0 if band == 'command' else 1,
                                'fallback_chunks': 0, 'chunk_durations_us': [90000] if band == 'long' else None,
                                'uid': 123, 'warm_observation': warm_observation, 'stop_to_terminal_ms': 200})
        for i in range(50):
            records.append({'id': f'cold-{i}', 'band': 'short', 'cohort': 'controlled_cold', 'status': 'delivered',
                            'post_vad_ms': 1000, 'stop_to_stage2_done_us': 200000, 'total_chunks': 1,
                            'fallback_chunks': 0, 'chunk_durations_us': None, 'unload_confirmed': True, 'stop_to_terminal_ms':200})
        records.append({'id': 'actual-1', 'band': 'short', 'cohort': 'actual_idle', 'status': 'delivered',
                        'post_vad_ms': 1000, 'stop_to_stage2_done_us': 300000, 'total_chunks': 1,
                        'fallback_chunks': 0, 'chunk_durations_us': None, 'unload_confirmed': True, 'idle_elapsed_ms': 600000, 'stop_to_terminal_ms':300})
        metrics = harness.benchmark(records)
        extra = {'id': 'short-failed', 'band': 'short', 'cohort': 'warm', 'status': 'asr_timeout',
                 'post_vad_ms': 1000, 'stop_to_stage2_done_us': None, 'total_chunks': 0,
                 'fallback_chunks': 0, 'chunk_durations_us': None, 'uid':123, 'warm_observation':warm_observation}
        with_failure = harness.benchmark(records + [extra])
        self.assertEqual(with_failure['warm']['short']['eligible'], 51)
        self.assertEqual(with_failure['warm']['short']['unobserved'], 1)
        pins = {'input_sha256': 'a' * 64, 'executable_sha256': 'b' * 64,
                'model_sha256': 'c' * 64, 'runtime_sha256': 'd' * 64, 'source_sha256': 'e' * 64}
        replay = {'kind': 'verified_silero_replay', 'samples': 16000, **pins}
        replay['digest'] = harness.record_digest(replay)
        early = {**extra, 'id': 'early', 'post_vad_ms': 0, 'capture_observed': True,
                 'pcm_sha256': pins['input_sha256'], 'eligibility_replay': replay}
        replayed = harness.benchmark(records + [early], pins)
        self.assertEqual(replayed['warm']['short']['eligible'], 51)
        self.assertEqual(replayed['warm']['short']['unobserved'], 1)

        self.assertEqual(metrics['warm']['short']['count'], 50)
        self.assertEqual(metrics['controlled_cold']['short']['count'], 50)
        self.assertEqual(metrics['actual_idle']['short']['count'], 1)
        self.assertNotIn('p95_us', metrics['actual_idle']['short'])
        self.assertEqual(metrics['actual_idle']['short']['samples_us'], [300000])
        missing_long = {**records[100], 'id': 'missing-long', 'chunk_durations_us': None, 'fallback_chunks': 1}
        with_missing = harness.benchmark(records + [missing_long])
        self.assertEqual(with_missing['warm']['long']['missing_chunk_sets'], 1)
        self.assertEqual(with_missing['warm']['long']['eligible'], 51)
        self.assertEqual(with_missing['warm']['long']['cleanup_completed'], 50)
        self.assertEqual(with_missing['warm']['long']['cleanup_failed'], 1)
        self.assertEqual(metrics['warm']['short']['p95_us'], 100047)
        with self.assertRaises(ValueError): harness.benchmark(records[1:])
        for replacement in ({'status':'asr_timeout'}, {'stop_to_stage2_done_us':0}, {'stop_to_stage2_done_us':300000}):
            invalid_endpoint = copy.deepcopy(records); invalid_endpoint[0].update(replacement)
            with self.assertRaises(ValueError): harness.benchmark(invalid_endpoint)
        invalid_warm = copy.deepcopy(records)
        invalid_warm[0]['warm_observation']['sockets']['llm'] = None
        with self.assertRaises(ValueError): harness.benchmark(invalid_warm)
        invalid_warm = copy.deepcopy(records)
        invalid_warm[0]['warm_observation']['cold_notice'] = True
        with self.assertRaises(ValueError): harness.benchmark(invalid_warm)
        invalid_warm = copy.deepcopy(records)
        invalid_warm[0]['warm_observation']['prime_id'] = None
        with self.assertRaises(ValueError): harness.benchmark(invalid_warm)
        corrupted = copy.deepcopy(records); corrupted[100]['chunk_durations_us'] = None
        with self.assertRaises(ValueError): harness.benchmark(corrupted)

    def test_at34c_uses_stage_pipeline_and_never_connects_unavailable_socket(self):
        import socket
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            root = pathlib.Path(temp); server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(str(root / 'llm.sock')); server.listen(1); server.setblocking(False)
            try:
                text = ' '.join(['word'] * 450)
                result, = harness.run_driver([{'id': 34, 'mode': 'stage_unavailable', 'profile': 'prompt',
                                               'text': text, 'duration_ms': 70000,
                                               'runtime': str(root), 'socket': str(root / 'llm.sock')}])
                self.assertEqual(result['text'], text)
                self.assertEqual((result['total_chunks'], result['fallback_chunks'], result['fallback_reason']), (1, 1, 'llm_unavailable'))
                with self.assertRaises(BlockingIOError): server.accept()
            finally:
                server.close()

    def test_at34c_collector_compares_independent_rule_output(self):
        faults = harness.collect_fault_runs()
        case = faults['at34c']
        self.assertEqual((len(case['input']), len(case['rule_output'])), (2249, 2250))
        self.assertTrue(case['rule_output'] == case['input'] + ' ', 'unexpected Rule-Cleaner result')
        self.assertTrue(case['output'] == case['rule_output'], 'unavailable result differs from Rule-Cleaner')
        self.assertTrue(harness.rule_safety(case['input'], case['output']))
        self.assertEqual((case['requests'], case['fallback_reason'], case['total_chunks'], case['fallback_chunks']), (0, 'llm_unavailable', 1, 1))
        self.assertEqual((case['rule_total_chunks'], case['rule_fallback_chunks'], case['rule_asr_adapter']), (1, 0, 'injected'))

    def test_at34c_token_count_is_bound_to_exact_fixture_and_pins(self):
        root = pathlib.Path(__file__).resolve().parents[2]
        artifacts = tomllib.loads((root / 'models/reference-models.toml').read_text())['artifacts']
        proof = (root / 'acceptance/m1/at34c-token-count.txt').read_bytes()
        self.assertEqual(harness.at34_token_count(harness.AT34_TRANSCRIPT, artifacts, proof), 450)
        with self.assertRaises(ValueError): harness.at34_token_count(harness.AT34_TRANSCRIPT + ' ', artifacts, proof)
        with self.assertRaises(ValueError): harness.at34_token_count(harness.AT34_TRANSCRIPT, artifacts, proof + b' ')
        changed = copy.deepcopy(artifacts)
        next(item for item in changed if item['name'] == 'qwen-cleanup')['sha256'] = 'f' * 64
        with self.assertRaises(ValueError): harness.at34_token_count(harness.AT34_TRANSCRIPT, changed, proof)
        cuda = tomllib.loads(harness.selected_manifest('cuda').decode())['artifacts']
        with self.assertRaises(ValueError): harness.at34_token_count(harness.AT34_TRANSCRIPT, cuda, proof)

    def test_at43a_stage_discards_truncated_reply(self):
        import socket, threading
        with tempfile.TemporaryDirectory(dir=pathlib.Path(__file__).parent) as temp:
            root = pathlib.Path(temp); server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(str(root / 'llm.sock')); os.chmod(root / 'llm.sock', 0o600); server.listen(8); server.settimeout(5)
            paths = []
            def serve():
                try:
                    while True:
                        conn, _ = server.accept()
                        with conn:
                            data = b''
                            while b'\r\n\r\n' not in data: data += conn.recv(4096)
                            header, body = data.split(b'\r\n\r\n', 1)
                            n = next(int(line.split(b':', 1)[1]) for line in header.split(b'\r\n') if line.lower().startswith(b'content-length:'))
                            while len(body) < n: body += conn.recv(4096)
                            path = header.split(b' ')[1].decode(); paths.append(path)
                            if path == '/tokenize': answer = {'tokens': [1, 2, 3]}
                            elif path == '/apply-template': answer = {'prompt': 'rendered'}
                            elif path == '/v1/chat/completions': answer = {'choices':[{'message':{'content':'REJECTED_CANARY'},'finish_reason':'length'}]}
                            else: raise AssertionError('unexpected endpoint')
                            payload = json.dumps(answer).encode(); conn.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: '+str(len(payload)).encode()+b'\r\nConnection: close\r\n\r\n'+payload)
                            if path == '/v1/chat/completions': break
                finally: server.close()
            thread = threading.Thread(target=serve); thread.start()
            result, = harness.run_driver([{'id': 43, 'mode': 'stage_ready', 'profile': 'prompt',
                                           'text': 'um, safe text', 'duration_ms': 2000,
                                           'runtime': str(root), 'socket': str(root / 'llm.sock')}])
            thread.join(timeout=6); self.assertFalse(thread.is_alive())
            self.assertEqual(result['text'], 'safe text')
            self.assertNotIn('REJECTED_CANARY', result['text'])
            self.assertEqual(result['fallback_reason'], 'truncated')
            self.assertEqual(result['fallback_chunks'], 1)
            self.assertEqual(paths.count('/v1/chat/completions'), 1)

    def test_missing_reference_data_never_passes(self):
        report = harness.verify_evidence({})
        self.assertFalse(report['reference_pass'])
        self.assertIn('missing', report['status'])

if __name__ == '__main__':
    unittest.main()
