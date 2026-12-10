import copy
import json
import pathlib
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

    def test_missing_reference_data_never_passes(self):
        report = harness.verify_evidence({})
        self.assertFalse(report['reference_pass'])
        self.assertIn('missing', report['status'])

if __name__ == '__main__':
    unittest.main()
