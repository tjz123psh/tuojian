#!/usr/bin/env python3
"""Source wiring guards; behavioral Rust tests still run in CI, not here."""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]


def source(path):
    return (ROOT / path).read_text()


class UserWorkflowWiring(unittest.TestCase):
    def test_longshot_has_separate_output_defaults(self):
        prefs = source('crates/tuojian-core/src/prefs.rs')
        self.assertIn('pub fn longshot_args(&self)', prefs)
        body = prefs.split('pub fn longshot_args(&self)', 1)[1].split('\n    }', 1)[0]
        self.assertNotIn('--no-copy', body)
        self.assertIn('--no-save', body)

    def test_every_interactive_longshot_entry_uses_its_defaults(self):
        for path in ('crates/tuojian-tray/src/main.rs',
                     'crates/tuojian-ui/src/portal_shortcuts.rs'):
            with self.subTest(path=path):
                self.assertIn('.longshot_args()', source(path))

    def test_unexpected_tray_shutdown_is_not_success(self):
        tray = source('crates/tuojian-tray/src/main.rs')
        run = tray.split('fn run()', 1)[1].split('\n/// Collapses', 1)[0]
        closed = run.split('if handle.is_closed()', 1)[1].split('\n        }', 1)[0]
        self.assertIn('Err(', closed)
        self.assertIn('Some(Message::Quit) => break', run)
        self.assertIn('handle.shutdown().wait();\n    Ok(0)', run)


if __name__ == '__main__':
    unittest.main()
