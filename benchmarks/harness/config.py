"""Validate experiments before launching any processes."""

from pathlib import Path
from typing import Literal
from urllib.parse import urlsplit

import yaml
from pydantic import (
    BaseModel, ConfigDict, Field, field_validator, model_validator,
)


ROOT = Path(__file__).resolve().parents[2]


class Settings(BaseModel):
    model_config = ConfigDict(extra="forbid", allow_inf_nan=False)


class Broker(Settings):
    url: str = "http://127.0.0.1:42069"
    managed: bool = True
    bind_host: str = "127.0.0.1"
    binary: str = "target/release/broker"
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
    kind: list[Literal["browser", "native"]] = Field(
        default_factory=lambda: ["browser"], min_length=1,
    )
    transport: Literal["http-polling"] = "http-polling"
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
        return [
            runtime for kind in self.kind
            for runtime in (self.browsers if kind == "browser" else ["native"])
        ]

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
        if len(set(self.kind)) != len(self.kind):
            raise ValueError("kind must not contain duplicates")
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

    @model_validator(mode="after")
    def contract(self):
        for name in ("module", "stdin", "expected_stdout"):
            path = getattr(self, name)
            if path and not (ROOT / path).is_file():
                raise ValueError(f"{name} file does not exist: {path}")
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
    broker: Broker = Field(default_factory=Broker)
    providers: Providers = Field(default_factory=Providers)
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
            expected = task.get("expected_stdout")
            if isinstance(expected, list) and len(expected) != len(names):
                raise ValueError(
                    "task expected_stdout and name arrays must have "
                    "equal length"
                )
            for index, name in enumerate(names):
                expanded.append({
                    **task, "name": name, "args": args[index],
                    "expected_stdout": (
                        expected[index] if isinstance(expected, list)
                        else expected
                    ),
                })
        return expanded

    @model_validator(mode="after")
    def matrix(self):
        names = [task.name for task in self.tasks]
        if len(set(names)) != len(names):
            raise ValueError("task names must be unique")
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
