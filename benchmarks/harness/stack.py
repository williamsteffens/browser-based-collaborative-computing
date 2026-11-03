"""Own only processes and browser sessions started for this run."""

import socket
import subprocess
import time
from contextlib import ExitStack
from urllib.parse import urlencode, urlsplit

import psutil

from .client import get_json, request
from .config import ROOT
from .resources import ResourceMonitor


class Stack:
    def __init__(self, config, workers, directory):
        self.config = config
        self.workers = workers
        self.directory = directory
        self.resources = ExitStack()
        self.processes = []
        self.pages = []
        self.resource_monitor = ResourceMonitor()

    def process(self, command, name):
        log = self.resources.enter_context(
            (self.directory / f"{name}.log").open("w"),
        )
        process = subprocess.Popen(
            command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        self.processes.append(process)
        self.resources.callback(self.stop_process, process)
        return process

    @staticmethod
    def stop_process(process):
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()

    def check(self):
        for process in self.processes:
            if process.poll() is not None:
                raise RuntimeError(f"process exited: {process.args}")

    def wait(self, probe, timeout=45):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.check()
            try:
                if probe():
                    return
            except OSError:
                pass
            time.sleep(0.2)
        raise TimeoutError("stack readiness timed out; inspect run logs")

    def __enter__(self):
        try:
            config = self.config
            base = config.broker.url
            if config.broker.managed:
                url = urlsplit(base)
                # Refuse to attach to or replace an unrelated listener.
                with socket.socket() as listener:
                    listener.setsockopt(
                        socket.SOL_SOCKET, socket.SO_REUSEADDR, 1,
                    )
                    listener.bind((url.hostname, url.port))
                self.process([
                    str(ROOT / config.broker.binary), "start",
                    "--host", "127.0.0.1", "--port", str(url.port),
                    "--transport", config.providers.transport,
                ], "broker")
            self.wait(lambda: request(base, "/health") == b"ok")
            if get_json(base, "/providers/status"):
                raise RuntimeError(
                    "benchmark requires a broker with no existing providers"
                )
            if config.providers.kind == "native":
                for index in range(self.workers):
                    process = self.process([
                        str(ROOT / config.providers.binary),
                        "--broker", base,
                        "--transport", config.providers.transport,
                    ], f"provider-{index + 1}")
                    self.resource_monitor.add(
                        f"provider-{index + 1}", [psutil.Process(process.pid)],
                    )
            else:
                self.start_browser()
            self.wait(lambda: len([
                provider for provider in get_json(base, "/providers/status")
                if provider["status"] == "Online"
            ]) == self.workers)
            return self
        except BaseException:
            self.resources.close()
            raise

    def start_browser(self):
        from playwright.sync_api import sync_playwright

        playwright = self.resources.enter_context(sync_playwright())
        browser_type = getattr(playwright, self.config.providers.browser)
        parent = psutil.Process()
        browser_roots = []
        for index in range(self.workers):
            before = {child.pid for child in parent.children(recursive=True)}
            browser = browser_type.launch(
                headless=self.config.providers.headless,
                handle_sigint=False,
                handle_sigterm=False,
            )
            self.resources.callback(browser.close)
            children = {
                child.pid: child for child in parent.children(recursive=True)
                if child.pid not in before
                and not any(root in child.parents() for root in browser_roots)
            }
            roots = [
                child for child in children.values()
                if child.ppid() not in children
            ]
            if not roots:
                raise RuntimeError("cannot identify browser worker processes")
            browser_roots.extend(roots)
            self.resource_monitor.add(f"provider-{index + 1}", roots)
            context = browser.new_context()
            self.resources.callback(context.close)
            page = context.new_page()
            self.pages.append(page)
            query = urlencode({
                "autostart": "1", "name": f"benchmark-{index + 1}",
            })
            url = f"{self.config.broker.url}/provider/?{query}"
            response = page.goto(url)
            if response is None or not response.ok:
                raise RuntimeError(f"provider page failed to load: {url}")
            page.wait_for_function(
                "document.querySelector('#status')?.textContent "
                "=== 'Waiting for work'",
            )

    def __exit__(self, *error):
        # Phases drain before normal teardown. Failures still close all owned
        # resources; an external broker is never terminated.
        self.resources.close()
