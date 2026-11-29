"""Check trace streaming and cleanup without launching Chrome."""

import base64
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from pydantic import ValidationError

from benchmarks.harness.config import Providers
from benchmarks.harness.tracing import ChromeTrace, validate_trace
from benchmarks.harness.stack import Stack


class TraceTests(unittest.TestCase):
    def test_trace_stream_handles_completion_before_command_reply(self):
        payload = json.dumps({"traceEvents": [{
            "name": "TracingStartedInBrowser",
            "args": {"data": {"frames": [{"frame": "provider-frame"}]}},
        }, {"name": "ProfileChunk"}]}).encode()
        browser = Mock(capabilities={
            "goog:chromeOptions": {"debuggerAddress": "127.0.0.1:1234"},
        })
        browser.execute_cdp_cmd.return_value = {
            "targetInfo": {"targetId": "provider-page"},
        }
        messages = [
            {"id": 1, "result": {}},
            {"method": "Tracing.tracingComplete", "params": {"stream": "1"}},
            {"id": 2, "result": {}},
            {"id": 3, "result": {"data": base64.b64encode(payload).decode(),
                                 "base64Encoded": True, "eof": True}},
            {"id": 4, "result": {}},
        ]
        with tempfile.TemporaryDirectory() as directory, patch(
            "benchmarks.harness.tracing.urlopen",
        ) as metadata, patch(
            "benchmarks.harness.tracing.create_connection",
        ) as connect:
            metadata.return_value.__enter__.return_value.read.return_value = (
                json.dumps([{"id": "other", "webSocketDebuggerUrl": "ws://wrong"},
                            {"id": "provider-page", "webSocketDebuggerUrl":
                             "ws://localhost/devtools/page/provider-page"}])
            )
            connection = connect.return_value
            connection.recv.side_effect = [json.dumps(row) for row in messages]
            path = Path(directory) / "trace.json"
            ChromeTrace(browser, path).stop()
            self.assertEqual(path.read_bytes(), payload)
            self.assertFalse(path.with_name("trace.json.part").exists())
            connection.close.assert_called_once()
            self.assertEqual(connect.call_args.args[0],
                             "ws://localhost/devtools/page/provider-page")
            commands = [json.loads(call.args[0]) for call
                        in connection.send.call_args_list]
            self.assertEqual([row["method"] for row in commands], [
                "Tracing.start", "Tracing.end", "IO.read", "IO.close",
            ])

    def test_tracing_requires_local_chrome(self):
        self.assertFalse(Providers().chrome_trace)
        self.assertTrue(Providers(chrome_trace=True).chrome_trace)
        for options in ({"kind": ["native"]}, {"browsers": ["firefox"]},
                        {"grid_url": "http://grid:4444",
                         "broker_url": "http://broker:42069"}):
            with self.subTest(options=options), self.assertRaises(
                ValidationError,
            ):
                Providers(chrome_trace=True, **options)

    def test_browser_root_trace_without_frames_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "trace.json"
            path.write_text(json.dumps({"traceEvents": [{
                "name": "TracingStartedInBrowser", "args": {},
            }, {"name": "ProfileChunk"}]}))
            with self.assertRaisesRegex(RuntimeError, "no page frames"):
                validate_trace(path)

    def test_collection_failure_is_saved_and_does_not_mask_run_results(self):
        with tempfile.TemporaryDirectory() as directory:
            stack = Stack(Mock(), 1, Path(directory), browser="chrome")
            trace = Mock(path=Path(directory) / "provider-1-trace.json")
            trace.stop.side_effect = TimeoutError("collection timed out")
            stack.traces = [trace]
            stack.stop_traces()
            self.assertEqual(stack.traces, [])
            self.assertEqual(
                (Path(directory) / "provider-1-trace.error.log").read_text(),
                "collection timed out",
            )
            stack.stop_traces()
            trace.stop.assert_called_once()
