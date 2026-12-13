"""Check Selenium session creation, cleanup, and remote metric handling."""

import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from pydantic import ValidationError
from selenium.common.exceptions import TimeoutException

from benchmarks.harness.config import Providers, ROOT
from benchmarks.harness.stack import Stack
from benchmarks.tests.test_harness import configuration


class SeleniumTests(unittest.TestCase):
    def test_native_comparison_starts_processes(self):
        settings = self.settings(kind=["browser", "native"])
        settings.broker.managed = False
        with tempfile.TemporaryDirectory() as directory:
            stack = Stack(settings, 2, Path(directory), browser="native")
            with (
                patch.object(stack, "wait"),
                patch.object(stack, "process") as process,
                patch.object(stack, "start_browser") as browser,
                patch.object(stack.resource_monitor, "add") as add,
                patch("benchmarks.harness.stack.get_json", return_value=[]),
                patch("benchmarks.harness.stack.psutil.Process"),
            ):
                with stack:
                    self.assertEqual(process.call_count, 2)
                    self.assertEqual(add.call_count, 2)
                    self.assertEqual(process.call_args.args[0], [
                        str(ROOT / settings.providers.binary),
                        "--broker", settings.broker.url,
                        "--transport", "http-polling",
                        "--poll-interval-ms", "1000",
                    ])
                    browser.assert_not_called()

    def test_runtime_selection(self):
        self.assertEqual(Providers().runtimes, ["chrome"])
        self.assertEqual(
            Providers(kind=["browser", "native"]).runtimes,
            ["chrome", "native"],
        )
        self.assertEqual(Providers(kind="native").runtimes, ["native"])
        self.assertEqual(
            Providers(kind=["native", "browser"]).runtimes,
            ["native", "chrome"],
        )

    def settings(self, **values):
        data = configuration()
        data["providers"] = {"kind": "browser", **values}
        # Browser setup does not need a validated task or a live broker.
        data["tasks"] = []
        return SimpleNamespace(
            providers=Providers.model_validate(data["providers"]),
            broker=SimpleNamespace(url="http://127.0.0.1:42069"),
        )

    def test_local_sessions_and_resource_attribution(self):
        driver = Mock()
        driver.service.process.pid = 123
        root = Mock()
        with tempfile.TemporaryDirectory() as directory:
            stack = Stack(self.settings(), 2, Path(directory))
            with patch(
                "selenium.webdriver.Chrome", return_value=driver,
            ) as start:
                with patch(
                    "benchmarks.harness.stack.psutil.Process",
                ) as process:
                    process.return_value.children.return_value = [root]
                    with patch.object(stack.resource_monitor, "add") as add:
                        with patch(
                            "selenium.webdriver.support.ui.WebDriverWait",
                        ):
                            stack.start_browser()
                        self.assertEqual(start.call_count, 2)
                        self.assertEqual(add.call_count, 2)
                        self.assertEqual(add.call_args.args[1], [root])
                options = start.call_args.kwargs["options"]
                self.assertIn("--headless", options.arguments)
            stack.resources.close()
            self.assertEqual(driver.quit.call_count, 2)

    def test_grid_uses_public_broker_and_marks_resources_unavailable(self):
        driver = Mock()
        settings = self.settings(
            grid_url="http://grid:4444", broker_url="http://broker:42069",
        )
        with tempfile.TemporaryDirectory() as directory:
            stack = Stack(settings, 1, Path(directory))
            with patch(
                "selenium.webdriver.Remote", return_value=driver,
            ) as start:
                with patch("selenium.webdriver.support.ui.WebDriverWait"):
                    stack.start_browser()
            self.assertEqual(start.call_args.kwargs["command_executor"],
                             "http://grid:4444")
            self.assertTrue(driver.get.call_args.args[0].startswith(
                "http://broker:42069/provider/?",
            ))
            sample = stack.resource_monitor.sample()[0]
            self.assertFalse(sample["available"])
            self.assertIsNone(sample["cpu_percent"])
            self.assertIn("Grid", sample["error"])
            stack.resources.close()
            driver.quit.assert_called_once()

    def test_failed_readiness_still_registers_session_cleanup(self):
        driver = Mock()
        with tempfile.TemporaryDirectory() as directory:
            stack = Stack(self.settings(
                grid_url="http://grid:4444", broker_url="http://broker:42069",
            ), 1, Path(directory))
            with patch("selenium.webdriver.Remote", return_value=driver):
                with patch(
                    "selenium.webdriver.support.ui.WebDriverWait",
                ) as wait:
                    wait.return_value.until.side_effect = TimeoutException()
                    with self.assertRaises(TimeoutException):
                        stack.start_browser()
            stack.resources.close()
            driver.quit.assert_called_once()

    def test_selects_firefox_from_browser_matrix(self):
        settings = self.settings(
            browsers=["chrome", "firefox"],
            grid_url="http://grid:4444", broker_url="http://broker:42069",
        )
        with tempfile.TemporaryDirectory() as directory:
            stack = Stack(settings, 1, Path(directory), browser="firefox")
            with patch("selenium.webdriver.Remote") as start:
                with patch("selenium.webdriver.support.ui.WebDriverWait"):
                    stack.start_browser()
                options = start.call_args.kwargs["options"]
                self.assertEqual(options.capabilities["browserName"], "firefox")
                self.assertIn("-headless", options.arguments)
            stack.resources.close()

    def test_legacy_browser_and_alias(self):
        self.assertEqual(Providers(browser="chromium").browsers, ["chrome"])

    def test_invalid_grid_configuration(self):
        for values in (
            {"grid_url": "http://grid:4444"},
            {"grid_url": "file:///tmp/grid", "broker_url": "http://broker"},
            {"broker_url": "http://broker/path"},
            {"kind": "native", "grid_url": "http://grid:4444"},
            {"kind": []},
            {"kind": ["native", "native"]},
            {"kind": ["unknown"]},
            {"browser": "webkit"},
            {"browsers": []},
            {"browsers": ["chrome", "chrome"]},
            {"browsers": ["chrome", "chromium"]},
            {"browsers": ["chrome"], "browser": "firefox"},
            {"browsers": ["chrome", "firefox"], "browser_binary": "/chrome"},
        ):
            with (
                self.subTest(values=values), self.assertRaises(ValidationError),
            ):
                Providers.model_validate(values)


if __name__ == "__main__":
    unittest.main()
