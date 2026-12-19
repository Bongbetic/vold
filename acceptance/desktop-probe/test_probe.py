#!/usr/bin/env python3
"""Self-tests for OQ-05 / OQ-04 redacted desktop probe verifier."""
import copy
import sys
import pathlib
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import probe


def make_valid(allowlisted=True, layer_events=False):
    record = {
        'schema': 1,
        'versions': {
            'niri': 'niri 26.04',
            'dms': 'dms 1.0',
            'wayland_data_control_backend': 'ext-data-control-v1',
        },
        'data_control_protocols': ['ext_data_control_v1', 'zwlr_data_control_v1'],
        'selected_data_control_protocol': 'ext_data_control_v1',
        'oq05': {
            'a_no_focused_window_on_popup': allowlisted,
            'b_identifies_focused_popup_namespace': allowlisted,
            'b_mapped_popup_switch_observed': allowlisted,
            'c_persistent_layers': [
                {'namespace': 'dms-bar', 'output': 'eDP-1', 'interactivity': 'none'},
                {'namespace': 'dms-dock', 'output': 'eDP-1', 'interactivity': 'on_demand'},
            ],
            'd_layer_events_supported': layer_events,
            'ondemand_proves_focus_claimed': False,
        },
        'layer_ignore_namespaces': ['dms-bar', 'dms-dock'],
        'layer_allow_namespaces': ['dms-launcher'] if allowlisted else [],
        'allowlisted_popup_enabled': allowlisted,
        'layer_poll_interval_ms': None if layer_events else 50,
        'oq04_browser_mimes': {
            'firefox': ['text/plain;charset=utf-8', 'text/html', 'text/_moz_htmlcontext'],
            'chromium': ['text/plain;charset=utf-8', 'text/html', 'chromium/x-internal-source-rfh-token'],
        },
        'conditional_at52_applicable': {
            'AT-52b': allowlisted,
            'AT-52c': allowlisted,
            'AT-52d': allowlisted,
            'AT-52g': allowlisted,
        },
    }
    record['digest'] = probe.record_digest(record)
    return record


def reseal(record):
    record['digest'] = probe.record_digest(record)
    return record


class DesktopProbeTests(unittest.TestCase):
    def test_valid_allowlisted_with_polling(self):
        res = probe.verify_evidence(make_valid(allowlisted=True, layer_events=False))
        self.assertTrue(res['oq05_pass'])
        self.assertTrue(res['allowlisted_popup_enabled'])
        self.assertTrue(res['polling_required'])

    def test_valid_q004b_fallback_with_events(self):
        res = probe.verify_evidence(make_valid(allowlisted=False, layer_events=True))
        self.assertTrue(res['oq05_pass'])
        self.assertFalse(res['allowlisted_popup_enabled'])
        self.assertFalse(res['polling_required'])

    def test_rejects_bad_digest(self):
        ev = make_valid()
        ev['versions']['niri'] = 'tampered'
        with self.assertRaises(ValueError):
            probe.verify_evidence(ev)

    def test_rejects_q004b_contradiction(self):
        ev = make_valid(allowlisted=True)
        ev['oq05']['b_mapped_popup_switch_observed'] = False
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev))

    def test_rejects_password_prompt_in_ignore_list(self):
        for bad in ('polkit-agent', 'pinentry-qt', 'ssh-askpass', 'password-prompt'):
            ev = make_valid()
            ev['layer_ignore_namespaces'].append(bad)
            with self.assertRaises(ValueError, msg=bad):
                probe.verify_evidence(reseal(ev))

    def test_rejects_ondemand_proves_focus_claim(self):
        ev = make_valid()
        ev['oq05']['ondemand_proves_focus_claimed'] = True
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev))

    def test_rejects_missing_data_control_or_unadvertised_selection(self):
        ev = make_valid()
        ev['data_control_protocols'] = []
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev))
        ev2 = make_valid()
        ev2['data_control_protocols'] = ['zwlr_data_control_v1']
        ev2['selected_data_control_protocol'] = 'ext_data_control_v1'
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev2))

    def test_rejects_polling_contradictions(self):
        ev = make_valid(layer_events=True)
        ev['layer_poll_interval_ms'] = 50
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev))
        ev2 = make_valid(layer_events=False)
        ev2['layer_poll_interval_ms'] = None
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev2))

    def test_rejects_missing_browser_mimes(self):
        ev = make_valid()
        del ev['oq04_browser_mimes']['chromium']
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev))

    def test_rejects_forbidden_sensitive_fields(self):
        for field in ('text', 'transcript', 'clipboard_text', 'raw_keys'):
            ev = copy.deepcopy(make_valid())
            ev[field] = 'secret'
            with self.assertRaises(ValueError, msg=field):
                probe.verify_evidence(reseal(ev))

    def test_rejects_mismatched_conditional_applicability(self):
        ev = make_valid(allowlisted=False)
        ev['conditional_at52_applicable']['AT-52g'] = True
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev))

    def test_allows_single_browser_waiver_and_rejects_invalid_waivers(self):
        ev = make_valid(allowlisted=False, layer_events=False)
        ev['oq04_browser_mimes']['firefox'] = {
            'waived': True,
            'reason': 'Firefox not installed on reference host',
        }
        self.assertTrue(probe.verify_evidence(reseal(ev))['oq05_pass'])

        # Reject waiving both browsers.
        ev_both = copy.deepcopy(ev)
        ev_both['oq04_browser_mimes']['chromium'] = {
            'waived': True,
            'reason': 'Not installed',
        }
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev_both))

        # Reject empty waiver reason.
        ev_empty = copy.deepcopy(ev)
        ev_empty['oq04_browser_mimes']['firefox'] = {'waived': True, 'reason': '   '}
        with self.assertRaises(ValueError):
            probe.verify_evidence(reseal(ev_empty))


if __name__ == '__main__':
    unittest.main()
