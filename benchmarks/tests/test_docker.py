"""Exercise Docker budgets, resource accounting, and owned-resource cleanup."""

import json
import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import Mock, patch

from pydantic import ValidationError

from benchmarks.harness.config import Experiment, Resources
from benchmarks.harness.docker_backend import (
    ContainerMonitor, DockerStack, prepare_docker, resource_options,
)
from benchmarks.tests.test_harness import configuration


def docker_config():
    data = configuration()
    data["execution"] = {"backend": "docker", "docker": {"build": False}}
    data["experiment"]["workers"] = [2]
    data["broker"] = {"resources": {"cpus": 1, "memory": "1g"}}
    data["providers"] = {
        "resources": {"cpus": 1, "memory": "2g"},
        "instances": [
            {"name": "native-small", "kind": "native",
             "resources": {"cpus": 0.5, "cpuset_cpus": "0-1"}},
            {"name": "chrome-large", "kind": "browser",
             "resources": {"cpus": 2, "memory": "4g"}},
        ],
    }
    return Experiment.model_validate(data)


def container(name="test"):
    result = Mock(id=f"id-{name}")
    result.attrs = {
        "Image": "sha256:image", "Config": {"Hostname": name},
        "HostConfig": {"Memory": 256 * 2 ** 20, "CpuQuota": 50_000,
                       "CpuPeriod": 100_000},
        "State": {"Running": True, "OOMKilled": False, "ExitCode": 0},
        "NetworkSettings": {"Ports": {
            "4444/tcp": [{"HostPort": "49152"}],
        }},
    }
    result.logs.return_value = b"container log\n"
    result.stats.return_value = stats(100_000_000, 1_000_000_000, 10, 2)
    return result


def stats(cpu, system, periods, throttled):
    return {
        "cpu_stats": {
            "cpu_usage": {"total_usage": cpu},
            "system_cpu_usage": system, "online_cpus": 4,
            "throttling_data": {
                "periods": periods, "throttled_periods": throttled,
                "throttled_time": 50_000_000,
            },
        },
        "memory_stats": {"usage": 128 * 2 ** 20, "limit": 256 * 2 ** 20},
    }


class DockerConfigTests(unittest.TestCase):
    def test_individual_limits_inherit_only_unspecified_defaults(self):
        config = docker_config()
        self.assertEqual(config.providers.runtimes, ["mixed"])
        small, large = config.providers.for_run(2, "mixed")
        self.assertEqual(small.resources.memory, "2g")
        self.assertEqual(resource_options(small.resources), {
            "cpu_period": 100_000, "cpu_quota": 50_000,
            "mem_limit": "2g", "memswap_limit": "2g",
            "cpuset_cpus": "0-1",
        })
        self.assertEqual(large.resources.cpus, 2)
        self.assertEqual(large.resources.memory, "4g")
        self.assertIsNone(large.resources.cpuset_cpus)
        self.assertEqual(len(config.providers.for_run(1, "mixed")), 1)
        self.assertEqual(Experiment.model_validate(config.model_dump()), config)

    def test_homogeneous_matrix_is_preserved(self):
        data = docker_config().model_dump()
        data["providers"]["instances"] = []
        data["providers"]["kind"] = ["browser", "native"]
        config = Experiment.model_validate(data)
        self.assertEqual(config.providers.runtimes, ["chrome", "native"])
        self.assertEqual([row.runtime for row in
                          config.providers.for_run(2, "native")],
                         ["native", "native"])
        self.assertTrue(all(row.resources.memory == "2g" for row in
                            config.providers.for_run(2, "chrome")))

    def test_invalid_budgets_and_conflicting_backends(self):
        for resources in (
            {"cpus": 0}, {"cpus": 0.001}, {"cpus": float("nan")},
            {"memory": "0g"}, {"memory": "1m"}, {"memory": "2gb"},
            {"cpuset_cpus": "1;exit"}, {"cpuset_cpus": "3-1"},
        ):
            with self.subTest(resources=resources), self.assertRaises(
                ValidationError,
            ):
                Resources.model_validate(resources)
        original = docker_config().model_dump()
        variants = []
        local = deepcopy(original)
        local["execution"]["backend"] = "local"
        variants.append(local)
        external = deepcopy(original)
        external["broker"]["managed"] = False
        variants.append(external)
        excess = deepcopy(original)
        excess["experiment"]["workers"] = [3]
        variants.append(excess)
        duplicate = deepcopy(original)
        duplicate["providers"]["instances"][1]["name"] = "native-small"
        variants.append(duplicate)
        tracing = deepcopy(original)
        tracing["providers"]["chrome_trace"] = True
        variants.append(tracing)
        for values in variants:
            with self.subTest(values=values), self.assertRaises(
                ValidationError,
            ):
                Experiment.model_validate(values)


class ContainerMetricTests(unittest.TestCase):
    def test_quota_memory_and_throttling_use_interval_deltas(self):
        current = container()
        monitor = ContainerMonitor()
        monitor.add("provider-1", current)
        current.stats.return_value = stats(
            200_000_000, 2_000_000_000, 20, 4,
        )
        row = monitor.sample()[0]
        self.assertEqual(row["cpu_percent"], 40)
        self.assertEqual(row["cpu_quota_percent"], 80)
        self.assertEqual(row["container_memory_bytes"], 128 * 2 ** 20)
        self.assertEqual(row["memory_limit_percent"], 50)
        self.assertEqual(row["throttled_periods_percent"], 20)
        self.assertEqual(row["throttled_seconds"], 0.05)
        self.assertIsNone(row["memory_rss_bytes"])
        self.assertTrue(row["available"])

    def test_missing_counters_and_limits_remain_unknown(self):
        current = container()
        current.attrs["HostConfig"] = {"Memory": 0, "CpuQuota": 0}
        current.stats.return_value = {"cpu_stats": {}, "memory_stats": {}}
        monitor = ContainerMonitor()
        monitor.add("provider-1", current)
        row = monitor.sample()[0]
        for field in ("cpu_percent", "cpu_quota_percent",
                      "memory_limit_bytes", "memory_limit_percent",
                      "throttled_periods_percent", "throttled_seconds"):
            self.assertIsNone(row[field], field)

    def test_oom_exit_is_unavailable_not_zero_resource_use(self):
        current = container()
        monitor = ContainerMonitor()
        monitor.add("provider-1", current)
        current.attrs["State"].update(Running=False, OOMKilled=True)
        row = monitor.sample()[0]
        self.assertTrue(row["oom_killed"])
        self.assertFalse(row["available"])
        self.assertIsNone(row["cpu_percent"])
        self.assertIsNone(row["container_memory_bytes"])


class DockerLifecycleTests(unittest.TestCase):
    def setup_client(self):
        client = Mock()
        client.networks.create.return_value.name = "isolated-network"
        client.events.return_value = []
        created = []

        def create(image, **options):
            current = container(options["hostname"])
            created.append(current)
            return current

        client.containers.create.side_effect = create
        return client, created

    def test_mixed_run_has_independent_containers_and_cleans_up(self):
        client, created = self.setup_client()
        images = {key: {"id": f"sha256:{key}"}
                  for key in ("broker", "native", "chrome")}

        def probe(base, path):
            if path == "/status":
                return {"value": {"ready": True}}
            return [{"worker_id": str(index), "hostname": name,
                     "status": "Online"}
                    for index, name in enumerate(
                        ("native-small", "chrome-large")[:len(created) - 1],
                    )]

        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            with (
                patch("benchmarks.harness.docker_backend.request",
                      return_value=b"ok"),
                patch("benchmarks.harness.docker_backend.get_json",
                      side_effect=probe),
                patch("benchmarks.harness.stack.get_json", side_effect=probe),
                patch("selenium.webdriver.Remote") as remote,
                patch("selenium.webdriver.support.ui.WebDriverWait"),
            ):
                with DockerStack(docker_config(), 2, directory, "mixed",
                                 client, {"images": images}) as stack:
                    self.assertEqual(len(stack.containers), 3)
                    self.assertEqual(len(stack.browsers), 1)
                    calls = client.containers.create.call_args_list
                    self.assertEqual(calls[1].kwargs["cpu_quota"], 50_000)
                    self.assertEqual(calls[2].kwargs["cpu_quota"], 200_000)
                    self.assertEqual(calls[2].kwargs["memswap_limit"], "4g")
                    self.assertEqual(calls[2].kwargs["environment"][
                        "SE_NODE_MAX_SESSIONS"
                    ], "1")
                    self.assertEqual(calls[0].args[0], "sha256:broker")
                    remote.return_value.get.assert_called_once_with(
                        "http://broker:42069/provider/?"
                        "autostart=1&name=chrome-large&http=fetch&cache=0&poll=1000"
                    )
                remote.return_value.quit.assert_called_once()
            for current in created:
                current.remove.assert_called_once_with(force=True, v=True)
            client.networks.create.return_value.remove.assert_called_once()
            inventory = json.loads((directory / "containers.json").read_text())
            self.assertEqual(len(inventory["containers"]), 3)
            self.assertEqual(inventory["containers"]["native-small"][
                "requested_resources"
            ]["cpus"], 0.5)
            self.assertEqual((directory / "broker.log").read_bytes(),
                             b"container log\n")

    def test_startup_failure_removes_only_owned_resources(self):
        client, _ = self.setup_client()
        client.containers.create.side_effect = [container("broker")]
        with tempfile.TemporaryDirectory() as directory:
            stack = DockerStack(
                docker_config(), 2, Path(directory), "mixed", client,
                {"images": {"broker": {"id": "sha256:broker"}}},
            )
            with patch("benchmarks.harness.docker_backend.request",
                       side_effect=RuntimeError("readiness failed")):
                with self.assertRaisesRegex(RuntimeError, "readiness failed"):
                    stack.__enter__()
            owned = stack.containers["broker"]
            owned.remove.assert_called_once_with(force=True, v=True)
            client.networks.create.return_value.remove.assert_called_once()
            client.containers.prune.assert_not_called()

    def test_prepare_resolves_images_before_returning(self):
        import docker

        client = Mock()
        client.api.base_url = "http+docker://localhost"
        client.info.return_value = {"OSType": "linux", "CgroupVersion": "2"}
        client.version.return_value = {"Version": "test"}
        client.images.get.side_effect = [
            Mock(id="sha256:broker", attrs={}),
            Mock(id="sha256:native", attrs={}),
            docker.errors.ImageNotFound("missing"),
        ]
        client.images.pull.return_value = Mock(id="sha256:chrome", attrs={})
        with tempfile.TemporaryDirectory() as directory:
            with patch("docker.from_env", return_value=client):
                connection, metadata = prepare_docker(
                    docker_config(), Path(directory),
                )
        self.assertIs(connection, client)
        self.assertEqual(metadata["images"]["chrome"]["id"], "sha256:chrome")
        client.api.build.assert_not_called()
        client.images.pull.assert_called_once()


if __name__ == "__main__":
    unittest.main()
