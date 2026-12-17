"""Validate experiments before launching any processes."""

from pathlib import Path
from typing import Literal
from urllib.parse import urlsplit

import yaml
from pydantic import (
    BaseModel, ConfigDict, Field, field_validator, model_validator,
)

from .churn import schedule, validate


ROOT = Path(__file__).resolve().parents[2]


class Settings(BaseModel):
    model_config = ConfigDict(extra="forbid", allow_inf_nan=False)


class Resources(Settings):
    cpus: float | None = Field(default=None, ge=0.01)
    memory: str | None = Field(default=None, pattern=r"^[1-9][0-9]*[kmg]$")
    cpuset_cpus: str | None = Field(
        default=None, pattern=r"^\d+(-\d+)?(,\d+(-\d+)?)*$",
    )

    @model_validator(mode="after")
    def limits(self):
        if self.memory:
            size = int(self.memory[:-1]) * {
                "k": 1024, "m": 1024 ** 2, "g": 1024 ** 3,
            }[self.memory[-1]]
            if size < 6 * 1024 ** 2:
                raise ValueError("Docker memory must be at least 6m")
        for group in (self.cpuset_cpus or "").split(","):
            if "-" in group:
                first, last = map(int, group.split("-"))
                if first > last:
                    raise ValueError("CPU affinity ranges must be ascending")
        return self


class DockerSettings(Settings):
    build: bool = True
    broker_image: str = "bbcc-benchmark-broker:local"
    native_image: str = "bbcc-benchmark-provider:local"
    browser_images: dict[str, str] = Field(default_factory=lambda: {
        browser: f"selenium/standalone-{browser}:4.54.0-20261124"
        for browser in ("chrome", "firefox", "edge")
    })
    shm_size: str = Field(default="512m", pattern=r"^[1-9][0-9]*[kmg]$")


class Network(Settings):
    # netem on the egress of the broker and every provider container (Docker
    # backend only): limits provider downloads, provider uploads and client
    # downloads. delay_ms applies per shaped container, so a provider-broker
    # round trip gains twice the delay.
    rate: str | None = Field(
        default=None, pattern=r"^[1-9][0-9]*(kbit|mbit|gbit)$",
    )
    delay_ms: float | None = Field(default=None, gt=0)
    image: str = "nicolaka/netshoot:v0.13"

    @property
    def shaped(self):
        return self.rate is not None or self.delay_ms is not None

    def netem(self):
        return ["netem",
                *(["delay", f"{self.delay_ms:g}ms"] if self.delay_ms else []),
                *(["rate", self.rate] if self.rate else [])]


class Execution(Settings):
    backend: Literal["local", "docker"] = "local"
    docker: DockerSettings = Field(default_factory=DockerSettings)


class ProviderInstance(Settings):
    name: str = Field(pattern=r"^[a-zA-Z][a-zA-Z0-9_-]*$")
    kind: Literal["browser", "native"] = "browser"
    browser: Literal["chrome", "firefox", "edge"] = "chrome"
    resources: Resources = Field(default_factory=Resources)

    @property
    def runtime(self):
        return "native" if self.kind == "native" else self.browser


class Broker(Settings):
    url: str = "http://127.0.0.1:42069"
    managed: bool = True
    bind_host: str = "127.0.0.1"
    binary: str = "target/release/broker"
    resources: Resources = Field(default_factory=Resources)
    # gzip compresses module and blob downloads served by the broker.
    compression: Literal["none", "gzip"] = "none"
    # need to support multiple schedulers in the future, but for now we only support FIFO
    # its currently not set by the cli so need for the next line
    # scheduler: Literal["fifo", "fair"] = "fifo"

    @model_validator(mode="after")
    def origin(self):
        url = urlsplit(self.url)
        if (url.scheme not in ("http", "https") or not url.hostname
                or url.path not in ("", "/") or url.query or url.fragment
                or url.username or url.password):
            raise ValueError("broker.url must be an HTTP(S) origin")
        if self.managed and (
            url.scheme != "http"
            or url.hostname not in ("127.0.0.1", "localhost")
            or url.port is None
        ):
            raise ValueError("managed broker needs a local HTTP URL and port")
        self.url = self.url.rstrip("/")
        return self


class Providers(Settings):
    resources: Resources = Field(default_factory=Resources)
    instances: list[ProviderInstance] = Field(default_factory=list)
    kind: list[Literal["browser", "native"]] = Field(
        default_factory=lambda: ["browser"], min_length=1,
    )
    # Browser providers only implement HTTP polling.
    transport: Literal["http-polling", "websocket"] = "http-polling"
    # How long an idle provider waits before asking for work again.
    poll_interval_ms: int = Field(default=1000, gt=0)
    # HTTP API used by browser providers; native providers ignore it.
    http_client: Literal["fetch", "xhr"] = "fetch"
    # Providers keep downloaded modules between jobs. Off by default so runs
    # stay comparable with results measured without caching.
    module_cache: bool = False
    browsers: list[Literal["chrome", "chromium", "firefox", "edge"]] = Field(
        default_factory=lambda: ["chrome"], min_length=1,
    )
    grid_url: str | None = None
    broker_url: str | None = None
    browser_binary: str | None = None
    browser_arguments: list[str] = Field(default_factory=list)
    headless: bool = True
    chrome_trace: bool = False
    binary: str = "target/release/provider"

    @property
    def runtimes(self):
        if self.instances:
            return ["mixed"]
        return [
            runtime for kind in self.kind
            for runtime in (self.browsers if kind == "browser" else ["native"])
        ]

    def for_run(self, workers, runtime):
        instances = self.instances[:workers] if self.instances else [
            ProviderInstance(
                name=f"provider-{index + 1}",
                kind="native" if runtime == "native" else "browser",
                browser="chrome" if runtime == "native" else runtime,
            ) for index in range(workers)
        ]
        return [self.with_resources(instance) for instance in instances]

    def with_resources(self, instance):
        return instance.model_copy(update={
            "resources": Resources.model_validate({
                **self.resources.model_dump(),
                **instance.resources.model_dump(exclude_unset=True),
            }),
        })

    def can_start(self, name):
        """Whether a provider of this name can join during a run."""
        if self.instances:
            return any(instance.name == name for instance in self.instances)
        prefix, _, number = name.partition("provider-")
        return not prefix and number.isdigit() and int(number) > 0

    def named(self, name, runtime):
        """The provider that joins under this name during a run."""
        for instance in self.instances:
            if instance.name == name:
                return self.with_resources(instance)
        return self.with_resources(ProviderInstance(
            name=name,
            kind="native" if runtime == "native" else "browser",
            browser="chrome" if runtime == "native" else runtime,
        ))

    @field_validator("kind", mode="before")
    @classmethod
    def legacy_kind(cls, value):
        return [value] if isinstance(value, str) else value


    @model_validator(mode="before")
    @classmethod
    def legacy_browser(cls, values):
        if isinstance(values, dict) and "browser" in values:
            values = dict(values)
            if "browsers" in values:
                raise ValueError("choose browsers or browser, not both")
            values["browsers"] = [values.pop("browser")]
        return values

    @model_validator(mode="after")
    def browser_settings(self):
        names = [instance.name.lower() for instance in self.instances]
        if len(set(names)) != len(names) or "broker" in names:
            raise ValueError("provider names must be unique and not broker")
        if len(set(self.kind)) != len(self.kind):
            raise ValueError("kind must not contain duplicates")
        if self.transport == "websocket" and (
            any(instance.kind == "browser" for instance in self.instances)
            or (not self.instances and "browser" in self.kind)
        ):
            raise ValueError("websocket transport requires native providers")
        self.browsers = [
            "chrome" if browser == "chromium" else browser
            for browser in self.browsers
        ]
        if len(set(self.browsers)) != len(self.browsers):
            raise ValueError("browsers must not contain duplicates")
        if self.browser_binary and len(self.browsers) > 1:
            raise ValueError("browser_binary requires a single browser")
        for name in ("grid_url", "broker_url"):
            value = getattr(self, name)
            if value is not None:
                url = urlsplit(value)
                if (url.scheme not in ("http", "https") or not url.hostname
                        or url.username or url.password or url.fragment
                        or url.query):
                    raise ValueError(f"providers.{name} must be an HTTP(S) URL")
                if name == "broker_url" and url.path not in ("", "/"):
                    raise ValueError("providers.broker_url must be an origin")
                setattr(self, name, value.rstrip("/"))
        if "browser" not in self.kind and (self.grid_url or self.broker_url):
            raise ValueError(
                "Grid and browser broker URLs require browser kind"
            )
        if self.grid_url and not self.broker_url:
            raise ValueError("Grid requires a broker_url reachable from nodes")
        if self.chrome_trace and (
            self.grid_url or "browser" not in self.kind
            or "chrome" not in self.browsers
        ):
            raise ValueError("chrome_trace requires a local Chrome provider")
        return self


class Task(Settings):
    name: str = Field(pattern=r"^[a-zA-Z0-9_-]+$")
    module: str = Field(min_length=1)
    args: list[str] = Field(default_factory=list)
    stdin: str | None = None
    expected_stdout: str = Field(min_length=1)
    work_units: float = Field(default=1, gt=0)
    work_unit: str = Field(default="jobs", min_length=1)

    @model_validator(mode="after")
    def contract(self):
        for name in ("module", "stdin", "expected_stdout"):
            path = getattr(self, name)
            if path and not (ROOT / path).is_file():
                raise ValueError(f"{name} file does not exist: {path}")
        return self


class ChurnEvent(Settings):
    # Seconds after the load starts submitting jobs. Warmup is unaffected.
    at_seconds: float = Field(ge=0)
    # stop kills a provider without warning, start adds a new provider,
    # pause freezes a provider that stays connected, resume unfreezes it.
    action: Literal["stop", "start", "pause", "resume"]
    provider: str = Field(pattern=r"^[a-zA-Z][a-zA-Z0-9_-]*$")
    # pause only: resume automatically after this many seconds.
    for_seconds: float | None = Field(default=None, gt=0)

    @model_validator(mode="after")
    def pause_only(self):
        if self.for_seconds is not None and self.action != "pause":
            raise ValueError("for_seconds applies only to pause")
        return self


class ExperimentSettings(Settings):
    repetitions: int = Field(default=3, gt=0)
    warmup_seconds: float = Field(default=10, ge=0)
    workers: list[int] = Field(min_length=1)
    concurrent_clients: list[int] = Field(
        default_factory=lambda: [16], min_length=1,
    )
    load_model: Literal["closed_loop"] = "closed_loop"
    jobs_per_run: int | None = Field(default=None, gt=0)
    duration_seconds: float | None = Field(default=None, gt=0)
    job_timeout_seconds: float = Field(default=60, gt=0)
    status_poll_interval_ms: int = Field(default=250, gt=0)
    continue_on_job_failure: bool = False
    # Provider arrivals, departures and inactivity during the measured phase.
    churn: list[ChurnEvent] = Field(default_factory=list)

    @model_validator(mode="after")
    def limits(self):
        if (self.jobs_per_run is None) == (self.duration_seconds is None):
            raise ValueError(
                "choose exactly one of jobs_per_run or duration_seconds"
            )
        for name in ("workers", "concurrent_clients"):
            counts = getattr(self, name)
            if any(count < 1 for count in counts):
                raise ValueError(f"{name} must contain positive counts")
            if len(set(counts)) != len(counts):
                raise ValueError(f"{name} must not contain duplicate counts")
        return self


class Measurement(Settings):
    include_uploads: bool = False
    include_output_download: bool = True


class Monitoring(Settings):
    host: str = "0.0.0.0"
    port: int = Field(default=9464, ge=1, le=65535)
    interval_seconds: float = Field(default=2, gt=0)
    final_scrape_seconds: float = Field(default=6, ge=0)


class Output(Settings):
    directory: str = "benchmark-results"


class Experiment(Settings):
    name: str = Field(pattern=r"^[a-zA-Z0-9_-]+$")
    execution: Execution = Field(default_factory=Execution)
    broker: Broker = Field(default_factory=Broker)
    providers: Providers = Field(default_factory=Providers)
    network: Network = Field(default_factory=Network)
    experiment: ExperimentSettings
    tasks: list[Task] = Field(min_length=1)
    measurement: Measurement = Field(default_factory=Measurement)
    monitoring: Monitoring = Field(default_factory=Monitoring)
    output: Output = Field(default_factory=Output)

    @field_validator("tasks", mode="before")
    @classmethod
    def expand_tasks(cls, tasks):
        if not isinstance(tasks, list):
            return tasks
        expanded = []
        for task in tasks:
            if not isinstance(task, dict) or not isinstance(
                task.get("name"), list,
            ):
                expanded.append(task)
                continue
            names = task["name"]
            args = task.get("args")
            if (not names or not isinstance(args, list)
                    or len(args) != len(names)
                    or any(not isinstance(row, list) for row in args)):
                raise ValueError(
                    "task name and args must be nonempty arrays of equal "
                    "length, with one argument array per name"
                )
            paired = {
                field: task[field]
                for field in ("expected_stdout", "work_units")
                if isinstance(task.get(field), list)
            }
            for field, values in paired.items():
                if len(values) != len(names):
                    raise ValueError(
                        f"task {field} and name arrays must have equal length"
                    )
            for index, name in enumerate(names):
                expanded.append({
                    **task, "name": name, "args": args[index],
                    **{field: values[index]
                       for field, values in paired.items()},
                })
        return expanded

    @model_validator(mode="after")
    def matrix(self):
        docker = self.execution.backend == "docker"
        instances = self.providers.instances
        if instances and max(self.experiment.workers) > len(instances):
            raise ValueError("workers exceeds the number of provider instances")
        budgets = [self.broker.resources, self.providers.resources] + [
            instance.resources for instance in instances
        ]
        if not docker and (instances or any(
            any(value is not None for value in budget.model_dump().values())
            for budget in budgets
        )):
            raise ValueError("provider instances and resources require Docker")
        if self.network.shaped and not docker:
            raise ValueError("network shaping requires the Docker backend")
        if docker:
            if not self.broker.managed:
                raise ValueError("Docker requires a managed broker")
            if (self.providers.grid_url or self.providers.broker_url
                    or self.providers.browser_binary
                    or self.providers.chrome_trace):
                raise ValueError(
                    "Docker manages browser endpoints and binaries; "
                    "chrome_trace is supported only by the local backend"
                )
            runtimes = ({item.runtime for item in instances} if instances
                        else set(self.providers.runtimes))
            missing = runtimes - {"native"} - set(
                self.execution.docker.browser_images,
            )
            if missing:
                raise ValueError(f"missing Docker browser images: {missing}")
        names = [task.name for task in self.tasks]
        if len(set(names)) != len(names):
            raise ValueError("task names must be unique")
        if self.experiment.churn:
            if self.providers.grid_url:
                raise ValueError(
                    "churn requires providers started by the harness"
                )
            steps = schedule(self.experiment.churn)
            for workers in self.experiment.workers:
                validate(steps, [
                    provider.name for provider in
                    self.providers.for_run(workers, "native")
                ], self.providers.can_start)
        if not self.measurement.include_output_download:
            raise ValueError("WASI validation requires output downloads")
        if not self.broker.managed and (
            len(self.tasks) * len(self.experiment.workers)
            * len(self.experiment.concurrent_clients)
            * self.experiment.repetitions
            * len(self.providers.runtimes) > 1
        ):
            raise ValueError(
                "external brokers support one run; use managed: true "
                "for an isolated experiment matrix"
            )
        return self


def load_config(path):
    return Experiment.model_validate(yaml.safe_load(Path(path).read_text()))
