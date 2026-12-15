import io
import os
import subprocess
import unittest
from contextlib import redirect_stderr, redirect_stdout
from unittest import mock

import guardrails


class GuardrailsRunnerTests(unittest.TestCase):
    def test_report_formats_plain_and_github_actions_diagnostics(self):
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop('GITHUB_ACTIONS', None)
            stderr = io.StringIO()
            with redirect_stderr(stderr):
                self.assertTrue(guardrails.report('http', 'crates/a.rs:12: bad client'))
                self.assertFalse(guardrails.report('size', 'warning: crates/a.rs:1: large file'))
            self.assertIn('error: http: crates/a.rs:12: bad client', stderr.getvalue())
            self.assertIn('warning: size: crates/a.rs:1: large file', stderr.getvalue())

        with mock.patch.dict(os.environ, {'GITHUB_ACTIONS': 'true'}):
            stdout = io.StringIO()
            with redirect_stdout(stdout):
                self.assertTrue(guardrails.report('http', 'crates/a,b.rs:7: 100% bad'))
                self.assertFalse(guardrails.report('size', 'warning: crates/a.rs:1: large'))
            self.assertIn('::error file=crates/a%2Cb.rs,line=7::http: 100%25 bad', stdout.getvalue())
            self.assertIn('::warning file=crates/a.rs,line=1::size: large', stdout.getvalue())

    def test_main_exit_codes_for_warnings_failures_and_input_errors(self):
        with mock.patch.object(guardrails, 'checks', return_value=[
            ('a', []),
            ('b', ['warning: crates/x.rs:1: heads up']),
        ]), mock.patch('sys.argv', ['guardrails.py']):
            stdout, stderr = io.StringIO(), io.StringIO()
            with redirect_stdout(stdout), redirect_stderr(stderr):
                self.assertEqual(guardrails.main(), 0)
            self.assertIn('guardrails: 2/2 passed, 1 warnings', stdout.getvalue())

        with mock.patch.object(guardrails, 'checks', return_value=[
            ('a', []),
            ('b', ['crates/x.rs:4: broken']),
        ]), mock.patch('sys.argv', ['guardrails.py']):
            stdout, stderr = io.StringIO(), io.StringIO()
            with redirect_stdout(stdout), redirect_stderr(stderr):
                self.assertEqual(guardrails.main(), 1)
            self.assertIn('guardrails: 1/2 passed, 0 warnings', stdout.getvalue())
            self.assertIn('failed: b', stderr.getvalue())

        with mock.patch.object(guardrails, 'checks', side_effect=subprocess.CalledProcessError(1, ['cargo'])), \
                mock.patch('sys.argv', ['guardrails.py']):
            stderr = io.StringIO()
            with redirect_stderr(stderr):
                self.assertEqual(guardrails.main(), 1)
            self.assertIn('cannot read check inputs', stderr.getvalue())


if __name__ == '__main__':
    unittest.main()
