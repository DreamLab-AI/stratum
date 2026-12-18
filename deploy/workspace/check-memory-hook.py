"""Offline contract checks for member memory hooks."""
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch


class Hooks(unittest.TestCase):
    def test_merge(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            path = home / '.claude/settings.json'
            path.parent.mkdir()
            path.write_text('{"hooks":{"Stop":[{"hooks":[{"command":"existing"}]}]}}')
            for _ in range(2):
                module['install'](home, home / 'hook')
            entries = json.loads(path.read_text())['hooks']['Stop']
            self.assertEqual(len(entries), 2)
            self.assertEqual(entries[0]['hooks'][0]['command'], 'existing')
            self.assertIn('PreInvocation', json.loads(
                (home / '.gemini/config/hooks.json').read_text())['stratum-memory'])

    def test_phrase(self):
        handle = module['handle']
        with patch.dict(handle.__globals__):
            from unittest.mock import Mock
            lookup = Mock(return_value=dict(mode='hybrid', results=[
                dict(key='note-1', value='A mechanic repaired the automobile.')]))
            handle.__globals__['call'] = lookup
            result = handle(dict(hook_event_name='UserPromptSubmit', prompt='car motor fix'))
            self.assertIn('automobile', str(result))
            self.assertEqual(lookup.call_count, 1)
            self.assertEqual(lookup.call_args.kwargs['query'], 'car motor fix')

    def test_recall(self):
        store = {}

        def call(tool, namespace, key='', value='', **kwargs):
            if tool == 'store':
                store[namespace, key] = value
                return dict(stored=True)
            if tool == 'retrieve':
                return dict(value=store.get((namespace, key)))
            return dict(results=[])

        handle = module['handle']
        with patch.dict(handle.__globals__, call=call), tempfile.TemporaryDirectory() as tmp:
            prompt = dict(cwd=tmp, hook_event_name='UserPromptSubmit')
            for text in ['normal prompt', 'remember: password xyz', 'remember: a\nb']:
                handle(dict(prompt, prompt=text))
            self.assertFalse(store)
            handle(dict(prompt, prompt='remember: use juniper'))
            self.assertIn('juniper', str(handle(dict(cwd=tmp, hook_event_name='SessionStart'))))
            self.assertIn('juniper', str(handle(dict(cwd=tmp, hookEventName='PreInvocation'))))
            self.assertIsNone(handle(dict(cwd=tmp + '/other', hook_event_name='SessionStart')))


module = runpy.run_path(str(Path(__file__).with_name('stratum-memory-hook')))
if __name__ == '__main__':
    unittest.main()
