"""Record local Chrome browser and worker activity through DevTools."""

import base64
import json
import time
from urllib.request import urlopen

from websocket import create_connection


def validate_trace(path):
    with path.open() as source:
        trace = json.load(source)
    if not any(event.get("name") == "TracingStartedInBrowser"
               and event.get("args", {}).get("data", {}).get("frames")
               for event in trace.get("traceEvents", [])):
        raise RuntimeError("Chrome trace has no page frames for DevTools")


class ChromeTrace:
    def __init__(self, browser, path):
        self.path = path
        address = browser.capabilities["goog:chromeOptions"]["debuggerAddress"]
        target_id = browser.execute_cdp_cmd(
            "Target.getTargetInfo", {},
        )["targetInfo"]["targetId"]
        with urlopen(f"http://{address}/json/list", timeout=10) as response:
            targets = json.load(response)
        # A browser-root trace lacks the page-frame metadata DevTools needs.
        endpoint = next(target["webSocketDebuggerUrl"] for target in targets
                        if target["id"] == target_id)
        self.socket = create_connection(
            endpoint, timeout=15, suppress_origin=True,
        )
        self.sequence = 0
        self.completed = None
        try:
            self.command("Tracing.start", {
                "categories": (
                    "devtools.timeline,v8,v8.execute,v8.wasm,loading,"
                    "blink.user_timing,disabled-by-default-devtools.timeline,"
                    "disabled-by-default-devtools.timeline.frame,"
                    "disabled-by-default-v8.cpu_profiler"
                ),
                "options": "sampling-frequency=1000",
                "transferMode": "ReturnAsStream",
                "streamFormat": "json",
            })
        except BaseException:
            self.socket.close()
            raise

    def receive(self, deadline):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("Chrome tracing command timed out")
        self.socket.settimeout(remaining)
        message = json.loads(self.socket.recv())
        if message.get("method") == "Tracing.tracingComplete":
            self.completed = message["params"]
        return message

    def command(self, method, params=None):
        self.sequence += 1
        self.socket.send(json.dumps({
            "id": self.sequence, "method": method, "params": params or {},
        }))
        deadline = time.monotonic() + 15
        while True:
            message = self.receive(deadline)
            if message.get("id") == self.sequence:
                if "error" in message:
                    raise RuntimeError(f"{method}: {message['error']}")
                return message.get("result", {})

    def stop(self):
        try:
            self.command("Tracing.end")
            deadline = time.monotonic() + 15
            while self.completed is None:
                self.receive(deadline)
            if self.completed.get("dataLossOccurred"):
                raise RuntimeError("Chrome trace buffer overflowed")
            stream = self.completed["stream"]
            temporary = self.path.with_name(self.path.name + ".part")
            with temporary.open("wb") as output:
                while True:
                    chunk = self.command("IO.read", {
                        "handle": stream, "size": 1024 * 1024,
                    })
                    data = chunk.get("data", "")
                    output.write(base64.b64decode(data)
                                 if chunk.get("base64Encoded")
                                 else data.encode("utf-8"))
                    if chunk.get("eof"):
                        break
            self.command("IO.close", {"handle": stream})
            validate_trace(temporary)
            temporary.replace(self.path)
        finally:
            self.socket.close()
