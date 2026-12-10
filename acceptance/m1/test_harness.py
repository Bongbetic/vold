import copy
import json
import pathlib
import os
import tempfile
import unittest

import harness

ROOT = pathlib.Path(__file__).resolve().parents[1] / 'fixtures' / 'golden'


class CorpusTests(unittest.TestCase):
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
        self.assertFalse(harness.golden_case(number, number['oracle'].replace('apples', 'oranges'), number['asr_reference']))
        self.assertFalse(harness.golden_case(number, number['oracle'] + ' and two apples', number['asr_reference']))
        ident = self.corpus['clips'][40]
        self.assertFalse(harness.golden_case(ident, ident['oracle'].replace('--force', '--Force'), ident['asr_reference']))
        self.assertFalse(harness.golden_case(ident, ident['oracle'].replace('--force', 'force'), ident['asr_reference']))
        like = self.corpus['clips'][60]
        self.assertFalse(harness.golden_case(like, like['oracle'].replace('like', 'do not like'), like['asr_reference']))
        self.assertFalse(harness.golden_case(like, like['oracle'].replace('like', "don't like"), like['asr_reference']))
        correction = self.corpus['clips'][80]
        self.assertFalse(harness.golden_case(correction, correction['oracle'].replace('Order ', 'Do not order '), correction['asr_reference']))

    def test_flag_speech_is_explicit_and_not_dashless_control(self):
        flag = self.corpus['clips'][40]
        self.assertIn('dash dash', flag['spoken'])
        self.assertNotEqual(flag['pcm_sha256'], '77d8bf72081c94225f5f4d8aaa8c4d64fc6797943e5ef663e00c15f56994eba3')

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
                'model_sha256': 'c' * 64, 'runtime_sha256': 'd' * 64}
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
                'model_sha256': 'c' * 64, 'runtime_sha256': 'd' * 64}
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

    def test_namespace_baseline_requires_same_uid_and_user_namespace(self):
        base = {'schema': 1, 'uid': 1000, 'userns_inode': 101, 'netns_inode': 202}
        base['digest'] = harness.record_digest(base)
        isolated = {'uid': 1000, 'userns_inode': 101, 'netns_inode': 303}
        self.assertTrue(harness.validate_namespace_baseline(base, isolated))
        for changed in ({**isolated, 'uid': 1001}, {**isolated, 'userns_inode': 102}, {**isolated, 'netns_inode': 202}):
            with self.assertRaises(ValueError): harness.validate_namespace_baseline(base, changed)
        base['netns_inode'] = 999
        with self.assertRaises(ValueError): harness.validate_namespace_baseline(base, isolated)

    def test_missing_reference_data_never_passes(self):
        report = harness.verify_evidence({})
        self.assertFalse(report['reference_pass'])
        self.assertIn('missing', report['status'])

if __name__ == '__main__':
    unittest.main()
