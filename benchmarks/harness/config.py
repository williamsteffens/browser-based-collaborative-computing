"""Validate experiments before launching any processes."""

import math
from pathlib import Path
from typing import Literal
from urllib.parse import urlsplit

import yaml
from pydantic import BaseModel, ConfigDict, Field, model_validator


ROOT = Path(__file__).resolve().parents[2]


class Settings(BaseModel):
    model_config = ConfigDict(extra="forbid", allow_inf_nan=False)


class Broker(Settings):
    url: str = "http://127.0.0.1:42069"
    managed: bool = True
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
    kind: Literal["browser", "native"] = "browser"
    transport: Literal["http-polling"] = "http-polling"
    browser: Literal["chromium", "firefox", "webkit"] = "chromium"
    headless: bool = True
    binary: str = "target/release/provider"


class Task(Settings):
    name: str = Field(pattern=r"^[a-zA-Z0-9_-]+$")
    execution: Literal["numeric_rpc", "wasi_command", "builtin"]
    module: str | None = None
    args: list[str] = Field(default_factory=list)
    stdin: str | None = None
    expected_stdout: str | None = None
    function: str | None = None
    arguments: list[int | float] = Field(default_factory=list)
    expected_value: object = None
    workload: str | None = None
    parameters: dict = Field(default_factory=dict)

    @model_validator(mode="after")
    def contract(self):
        if self.execution != "builtin" and not self.module:
            raise ValueError("WASM tasks require module")
        if self.execution == "numeric_rpc" and not self.function:
            raise ValueError("numeric_rpc requires function")
        if self.execution == "builtin" and not self.workload:
            raise ValueError("builtin requires workload")
        if self.execution == "wasi_command":
            if not self.expected_stdout:
                raise ValueError("wasi_command requires expected_stdout")
        elif "expected_value" not in self.model_fields_set:
            raise ValueError("value tasks require expected_value")
        if any(not math.isfinite(x) for x in self.arguments):
            raise ValueError("RPC arguments must be finite")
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

    @model_validator(mode="after")
    def matrix(self):
        names = [task.name for task in self.tasks]
        if len(set(names)) != len(names):
            raise ValueError("task names must be unique")
        if self.providers.kind == "browser" and any(
            task.execution == "builtin" for task in self.tasks
        ):
            raise ValueError("browser providers cannot execute builtins")
        if not self.measurement.include_output_download and any(
            task.execution == "wasi_command" for task in self.tasks
        ):
            raise ValueError("WASI validation requires output downloads")
        if not self.broker.managed and (
            len(self.tasks) * len(self.experiment.workers)
            * len(self.experiment.concurrent_clients)
            * self.experiment.repetitions > 1
        ):
            raise ValueError(
                "external brokers support one run; use managed: true "
                "for an isolated experiment matrix"
            )
        return self


def load_config(path):
    return Experiment.model_validate(yaml.safe_load(Path(path).read_text()))
