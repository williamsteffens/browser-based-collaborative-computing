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
    def __init__(self, config, workers, directory, browser=None):
        self.config = config
        self.browser = browser or config.providers.browsers[0]
        self.workers = workers
        self.directory = directory
        self.resources = ExitStack()
        self.processes = []
        self.browsers = []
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
                    "--host", config.broker.bind_host, "--port", str(url.port),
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
        from selenium import webdriver
        from selenium.webdriver.support.ui import WebDriverWait

        settings = self.config.providers
        browser_name = self.browser
        options_class, driver_class = {
            "chrome": (webdriver.ChromeOptions, webdriver.Chrome),
            "firefox": (webdriver.FirefoxOptions, webdriver.Firefox),
            "edge": (webdriver.EdgeOptions, webdriver.Edge),
        }[browser_name]
        for index in range(self.workers):
            options = options_class()
            if settings.headless:
                options.add_argument(
                    "-headless" if browser_name == "firefox" else "--headless"
                )
            if settings.browser_binary:
                options.binary_location = settings.browser_binary
            for argument in settings.browser_arguments:
                options.add_argument(argument)
            if settings.grid_url:
                browser = webdriver.Remote(
                    command_executor=settings.grid_url, options=options,
                )
            else:
                browser = driver_class(options=options)
            self.resources.callback(browser.quit)
            self.browsers.append(browser)
            name = f"provider-{index + 1}"
            if settings.grid_url:
                self.resource_monitor.add(
                    name, [], "remote Grid resource monitoring unavailable",
                )
            else:
                driver = psutil.Process(browser.service.process.pid)
                roots = driver.children()
                if not roots:
                    raise RuntimeError("cannot identify browser processes")
                self.resource_monitor.add(name, roots)
            query = urlencode({
                "autostart": "1", "name": f"benchmark-{index + 1}",
            })
            base = settings.broker_url or self.config.broker.url
            browser.set_page_load_timeout(45)
            browser.get(f"{base}/provider/?{query}")
            WebDriverWait(browser, 45).until(lambda driver: (
                driver.execute_script(
                    "return document.querySelector('#status')?.textContent"
                ) == "Waiting for work"
            ))

    def __exit__(self, *error):
        # Phases drain before normal teardown. Failures still close all owned
        # resources; an external broker is never terminated.
        self.resources.close()
