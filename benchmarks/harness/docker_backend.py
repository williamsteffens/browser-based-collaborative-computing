"""Local Docker lifecycle and container-scoped resource measurements."""

import json
import sys
import time
import uuid
from urllib.parse import urlencode, urlsplit

from .client import get_json, request
from .config import ROOT
from .stack import Stack


def resource_options(resources):
    options = {}
    if resources.cpus is not None:
        options.update(cpu_period=100_000,
                       cpu_quota=round(resources.cpus * 100_000))
    if resources.memory is not None:
        options.update(mem_limit=resources.memory,
                       memswap_limit=resources.memory)
    if resources.cpuset_cpus is not None:
        options["cpuset_cpus"] = resources.cpuset_cpus
    return options


def prepare_docker(config, directory):
    """Resolve every image before any run or measurement begins."""
    import docker

    client = docker.from_env(timeout=120)
    try:
        # npipe:// is Docker Desktop's local daemon on Windows.
        if not client.api.base_url.startswith((
            "http+docker://", "http://localhost:", "http://127.0.0.1:",
            "npipe://",
        )):
            raise ValueError("only a local Docker daemon is supported")
        info = client.info()
        if info.get("OSType") != "linux":
            raise ValueError("Docker backend requires Linux containers")
        if info.get("Warnings"):
            print("Docker warnings: " + "; ".join(info["Warnings"]),
                  file=sys.stderr, flush=True)
        settings = config.execution.docker
        runtimes = ({item.runtime for item in config.providers.instances}
                    if config.providers.instances
                    else set(config.providers.runtimes))
        images = {"broker": settings.broker_image}
        if "native" in runtimes:
            images["native"] = settings.native_image
        images.update({runtime: settings.browser_images[runtime]
                       for runtime in runtimes - {"native"}})
        if config.network.shaped:
            images["netem"] = config.network.image
        with (directory / "docker-build.log").open("w", buffering=1) as log:
            if settings.build:
                for target, image in (
                    ("broker", settings.broker_image),
                    ("provider", settings.native_image),
                ):
                    if target == "provider" and "native" not in runtimes:
                        continue
                    print(f"Building Docker image {image}", flush=True)
                    for event in client.api.build(
                        path=str(ROOT), target=target, tag=image,
                        rm=True, decode=True,
                    ):
                        log.write(json.dumps(event) + "\n")
                        if "error" in event:
                            raise RuntimeError(event["error"])
            resolved = {}
            for runtime, tag in images.items():
                try:
                    image = client.images.get(tag)
                except docker.errors.ImageNotFound:
                    if runtime in ("broker", "native"):
                        raise RuntimeError(
                            f"missing image {tag}; enable "
                            "execution.docker.build"
                        ) from None
                    print(f"Pulling Docker image {tag}", flush=True)
                    image = client.images.pull(tag)
                resolved[runtime] = {
                    "tag": tag, "id": image.id,
                    "digests": image.attrs.get("RepoDigests", []),
                }
        metadata = {
            "version": client.version(), "images": resolved,
            "engine": {key: info.get(key) for key in (
                "Name", "OSType", "Architecture", "NCPU", "MemTotal",
                "CgroupVersion", "CgroupDriver", "Warnings",
            )},
        }
        return client, metadata
    except BaseException:
        client.close()
        raise


class ContainerMonitor:
    def __init__(self):
        self.workers = {}

    def add(self, name, container, role="provider"):
        self.workers[name] = {
            "container": container, "role": role, "previous": None,
        }
        self.sample_worker(name)

    def sample_worker(self, name):
        worker = self.workers[name]
        container = worker["container"]
        row = {
            "worker": name, "role": worker["role"], "scope": "container",
            "container_id": container.id, "available": False, "error": None,
            "cpu_percent": None, "cpu_quota_percent": None,
            "memory_rss_bytes": None, "container_memory_bytes": None,
            "memory_limit_bytes": None, "memory_limit_percent": None,
            "throttled_periods_percent": None,
            "throttled_seconds": None, "oom_killed": None,
        }
        try:
            container.reload()
            row["oom_killed"] = container.attrs["State"].get("OOMKilled")
            if not container.attrs["State"].get("Running"):
                raise RuntimeError("container stopped")
            stats = container.stats(stream=False, one_shot=True)
            cpu = stats.get("cpu_stats", {})
            previous = worker["previous"]
            host = container.attrs["HostConfig"]
            quota = host.get("CpuQuota", 0)
            period = host.get("CpuPeriod", 0)
            if previous:
                total = cpu.get("cpu_usage", {}).get("total_usage")
                prior = previous.get("cpu_usage", {}).get("total_usage")
                system = cpu.get("system_cpu_usage")
                prior_system = previous.get("system_cpu_usage")
                cores = cpu.get("online_cpus") or len(
                    cpu.get("cpu_usage", {}).get("percpu_usage", []),
                )
                if (None not in (total, prior, system, prior_system)
                        and system > prior_system and total >= prior
                        and cores):
                    row["cpu_percent"] = (
                        100 * (total - prior) / (system - prior_system) * cores
                    )
                    if quota > 0 and period > 0:
                        row["cpu_quota_percent"] = (
                            row["cpu_percent"] / (quota / period)
                        )
                throttle = cpu.get("throttling_data", {})
                before = previous.get("throttling_data", {})
                if all(key in throttle and key in before for key in (
                    "periods", "throttled_periods",
                )):
                    periods = throttle["periods"] - before["periods"]
                    if periods > 0:
                        row["throttled_periods_percent"] = 100 * (
                            throttle["throttled_periods"]
                            - before["throttled_periods"]
                        ) / periods
            throttle = cpu.get("throttling_data", {})
            if "throttled_time" in throttle:
                row["throttled_seconds"] = throttle["throttled_time"] / 1e9
            memory = stats.get("memory_stats", {})
            row["container_memory_bytes"] = memory.get("usage")
            # Use the applied hard limit, never the host-sized stats fallback.
            row["memory_limit_bytes"] = host.get("Memory") or None
            if (row["memory_limit_bytes"]
                    and row["container_memory_bytes"] is not None):
                row["memory_limit_percent"] = (
                    100 * row["container_memory_bytes"]
                    / row["memory_limit_bytes"]
                )
            worker["previous"] = cpu
            row["available"] = True
        except Exception as error:
            row["error"] = str(error)
        return row

    def sample(self):
        return [self.sample_worker(name) for name in self.workers]


class DockerStack(Stack):
    def __init__(self, config, workers, directory, browser, client, metadata):
        super().__init__(config, workers, directory, browser)
        self.client = client
        self.images = metadata["images"]
        self.containers = {}
        self.resource_monitor = ContainerMonitor()
        self.run_id = "bbcc-benchmark-" + uuid.uuid4().hex
        self.network = None
        self.started_at = int(time.time())
        self.inventory = {}

    def launch(self, name, image, resources, **options):
        container = self.client.containers.create(
            self.images[image]["id"],
            name=f"{self.run_id}-{name}", hostname=name,
            network=self.network.name,
            networking_config={
                self.network.name: self.client.api.create_endpoint_config(
                    aliases=[name],
                ),
            },
            labels={"bbcc.benchmark.run": self.run_id},
            use_config_proxy=False,
            **resource_options(resources), **options,
        )
        self.containers[name] = container
        self.resources.callback(self.remove_container, name, container)
        self.record_container(name, container, resources)
        container.start()
        self.shape(name, container)
        self.record_container(name, container, resources)
        self.resource_monitor.add(
            name, container, "broker" if name == "broker" else "provider",
        )
        return container

    def shape(self, name, container):
        """Apply netem from a sidecar sharing the container's network."""
        network = self.config.network
        if not network.shaped:
            return
        # Values are validated in config, so the shell command is fixed text.
        command = " ".join([
            "tc qdisc replace dev eth0 root", *network.netem(),
            "&& tc qdisc show dev eth0",
        ])
        # containers.run returns no logs for some log drivers, so wait and
        # read them explicitly.
        sidecar = self.client.containers.create(
            self.images["netem"]["id"], ["sh", "-c", command],
            network_mode=f"container:{container.id}", cap_add=["NET_ADMIN"],
            labels={"bbcc.benchmark.run": self.run_id},
        )
        try:
            sidecar.start()
            status = sidecar.wait(timeout=60)["StatusCode"]
            output = sidecar.logs(stdout=True, stderr=True)
        finally:
            sidecar.remove(force=True)
        (self.directory / f"{name}-netem.txt").write_bytes(output)
        if status != 0:
            raise RuntimeError(
                f"netem for {name} failed ({status}): {output.decode()}"
            )

    def record_container(self, name, container, resources=None):
        container.reload()
        self.inventory[name] = {
            "id": container.id, "image_id": container.attrs["Image"],
            "requested_resources": (
                resources.model_dump() if resources else
                self.inventory.get(name, {}).get("requested_resources")
            ),
            "host_config": container.attrs["HostConfig"],
            "state": container.attrs["State"],
            "config": {key: container.attrs["Config"].get(key) for key in (
                "Image", "Cmd", "Entrypoint", "Hostname",
            )},
        }
        self.save_inventory()

    def save_inventory(self):
        (self.directory / "containers.json").write_text(json.dumps({
            "run_id": self.run_id, "network": (
                self.network.name if self.network else None
            ), "containers": self.inventory,
        }, indent=4))

    def cleanup(self, name, callback):
        try:
            callback()
        except Exception as error:
            (self.directory / f"{name}-cleanup.error.log").write_text(
                str(error),
            )
            print(f"Docker cleanup for {name}: {error}",
                  file=sys.stderr, flush=True)

    def remove_container(self, name, container):
        # Each cleanup is independent so one failure cannot strand its peers.
        errors = []
        try:
            container.stop(timeout=5)
        except Exception as error:
            errors.append(str(error))
        try:
            self.record_container(name, container)
            (self.directory / f"{name}.log").write_bytes(
                container.logs(timestamps=True),
            )
            events = list(self.client.events(
                since=self.started_at, until=int(time.time()) + 1,
                filters={"container": container.id, "event": "oom"},
                decode=True,
            ))
            self.inventory[name]["oom_events"] = events
            self.save_inventory()
        except Exception as error:
            errors.append(str(error))
        finally:
            try:
                container.remove(force=True, v=True)
            except Exception as error:
                errors.append(str(error))
        if errors:
            (self.directory / f"{name}-cleanup.error.log").write_text(
                "\n".join(errors),
            )
            print(f"Docker cleanup for {name}: {'; '.join(errors)}",
                  file=sys.stderr, flush=True)

    def check(self):
        for name, container in self.containers.items():
            if name in self.departed:
                continue
            container.reload()
            state = container.attrs["State"]
            if not state.get("Running"):
                self.record_container(name, container)
                raise RuntimeError(
                    f"container {name} exited: code={state.get('ExitCode')} "
                    f"OOMKilled={state.get('OOMKilled')}; inspect run logs"
                )

    def __enter__(self):
        try:
            self.network = self.client.networks.create(
                self.run_id, driver="bridge",
                labels={"bbcc.benchmark.run": self.run_id},
            )
            self.resources.callback(
                self.cleanup, "network", self.network.remove,
            )
            base = self.config.broker.url
            url = urlsplit(base)
            self.launch(
                "broker", "broker", self.config.broker.resources,
                ports={"42069/tcp": ("127.0.0.1", url.port)},
                command=["start", "--host", "0.0.0.0", "--port", "42069",
                         "--transport", self.config.providers.transport,
                         "--compression", self.config.broker.compression],
            )
            self.wait(lambda: request(base, "/health") == b"ok")
            if get_json(base, "/providers/status"):
                raise RuntimeError("Docker broker already has providers")
            for provider in self.config.providers.for_run(
                self.workers, self.browser,
            ):
                self.launch_provider(provider)
            self.wait(lambda: len([
                provider for provider in get_json(base, "/providers/status")
                if provider["status"] == "Online"
            ]) == self.workers)
            self.save_providers()
            self.prepare_arrivals()
            return self
        except BaseException:
            self.resources.close()
            raise

    def prepare_arrivals(self):
        """Boot browsers that join mid-run before measuring.

        A Selenium container takes tens of seconds to start, far longer than
        a person opening the provider page, and starting it inside the phase
        would also hold up later churn steps. A churn start then only opens
        the page in the waiting browser.
        """
        for name in self.arrivals():
            provider = self.config.providers.named(name, self.browser)
            if provider.kind == "native":
                continue
            self.standby[name] = self.prepare_container_browser(provider)
            # Not a provider until its page opens.
            self.resource_monitor.workers.pop(name, None)

    def launch_provider(self, provider):
        if provider.kind == "native":
            self.launch(
                provider.name, "native", provider.resources,
                command=["--broker", "http://broker:42069",
                         "--transport", self.config.providers.transport,
                         "--poll-interval-ms",
                         str(self.config.providers.poll_interval_ms),
                         *(["--module-cache"]
                           if self.config.providers.module_cache else [])],
            )
        else:
            self.start_container_browser(provider)

    def apply_churn(self, action, name):
        """Change one provider container mid-run; see churn.py."""
        if action == "start":
            if name in self.standby:
                self.open_provider_page(name, self.standby.pop(name))
                self.resource_monitor.add(name, self.containers[name])
            else:
                self.launch_provider(
                    self.config.providers.named(name, self.browser),
                )
            return
        container = self.containers[name]
        if action == "stop":
            # Departure without warning: the broker is never told.
            self.resume_frozen(name)
            self.departed.add(name)
            self.resource_monitor.workers.pop(name, None)
            container.kill()
        elif action == "pause":
            container.pause()
            self.frozen[name] = [container]
        else:
            self.resume_frozen(name)

    def resume_frozen(self, name):
        for container in self.frozen.pop(name, []):
            try:
                container.unpause()
            except Exception as error:
                print(f"Docker unpause for {name}: {error}",
                      file=sys.stderr, flush=True)

    def quit_container_browser(self, name, browser):
        # A browser stopped by churn lost its WebDriver session with it.
        if name not in self.departed:
            browser.quit()

    def start_container_browser(self, provider):
        self.open_provider_page(
            provider.name, self.prepare_container_browser(provider),
        )

    def prepare_container_browser(self, provider):
        """Start a browser container and session, without the provider page."""
        from selenium import webdriver

        container = self.launch(
            provider.name, provider.browser, provider.resources,
            ports={"4444/tcp": ("127.0.0.1", None)},
            shm_size=self.config.execution.docker.shm_size,
            environment={
                "SE_NODE_MAX_SESSIONS": "1",
                "SE_NODE_OVERRIDE_MAX_SESSIONS": "false",
                "SE_START_VNC": "false", "SE_START_NO_VNC": "false",
                # The harness sends no WebDriver commands once the provider
                # page runs, so Selenium's default 300 s idle timeout would
                # close the browser in the middle of a longer run.
                "SE_NODE_SESSION_TIMEOUT": "86400",
            },
        )
        # Docker Desktop can report the published port a moment after start.
        deadline = time.monotonic() + 30
        while not (container.attrs["NetworkSettings"]["Ports"] or {}).get(
            "4444/tcp",
        ):
            if time.monotonic() > deadline:
                raise RuntimeError(f"{provider.name}: no published port 4444")
            time.sleep(0.2)
            container.reload()
        port = container.attrs["NetworkSettings"]["Ports"]["4444/tcp"][0][
            "HostPort"
        ]
        endpoint = f"http://127.0.0.1:{port}"
        self.wait(lambda: get_json(endpoint, "/status")["value"]["ready"],
                  timeout=120)
        options = {
            "chrome": webdriver.ChromeOptions,
            "firefox": webdriver.FirefoxOptions,
            "edge": webdriver.EdgeOptions,
        }[provider.browser]()
        # Browser identity and WASI require a trustworthy origin on the bridge.
        if provider.browser == "firefox":
            options.set_preference("dom.securecontext.allowlist", "broker")
        else:
            options.add_argument(
                "--unsafely-treat-insecure-origin-as-secure=http://broker:42069"
            )
        if self.config.providers.headless:
            options.add_argument(
                "-headless" if provider.browser == "firefox" else "--headless"
            )
        for argument in self.config.providers.browser_arguments:
            options.add_argument(argument)
        browser = webdriver.Remote(command_executor=endpoint, options=options)
        self.resources.callback(
            self.cleanup, provider.name,
            lambda: self.quit_container_browser(provider.name, browser),
        )
        self.browsers.append(browser)
        browser.set_page_load_timeout(45)
        return browser

    def open_provider_page(self, name, browser):
        from selenium.webdriver.support.ui import WebDriverWait

        query = urlencode({
            "autostart": "1", "name": name,
            "http": self.config.providers.http_client,
            "cache": int(self.config.providers.module_cache),
            "poll": self.config.providers.poll_interval_ms,
        })
        browser.get(f"http://broker:42069/provider/?{query}")
        # Mid-run the queue is not empty, so a joining provider may go
        # straight to work without ever showing "Waiting for work".
        WebDriverWait(browser, 45).until(lambda driver: (
            driver.execute_script(
                "return document.querySelector('#status')?.textContent"
            ) in ("Waiting for work", "Executing", "Submitting result")
        ))
