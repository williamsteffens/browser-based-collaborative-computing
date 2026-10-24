"""Verify a broker/provider round trip with binaries or a running stack."""

import argparse
import json
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path


def request_json(base, path, payload=None):
    """Send a bounded HTTP request and decode its JSON response."""
    data = None if payload is None else json.dumps(payload).encode()
    request = urllib.request.Request(
        base + path,
        data=data,
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=2) as response:
        return json.load(response)


def wait_until(probe, processes, timeout=30):
    """Poll readiness or completion, failing early if either process exits."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for process in processes:
            if process.poll() is not None:
                raise RuntimeError(f"process exited: {process.args}")
        try:
            result = probe()
            if result:
                return result
        except (urllib.error.URLError, TimeoutError):
            pass
        time.sleep(0.1)
    raise TimeoutError("broker/provider smoke test timed out")


def verify_job(base, processes):
    """Check health, submit vector addition, and verify the provider result."""
    def healthy():
        with urllib.request.urlopen(base + "/health", timeout=2) as response:
            return response.read() == b"ok"

    wait_until(healthy, processes)
    job = request_json(base, "/jobs", {
        "workload": "vector_add",
        "parameters": {"a": [1, -2, 0.5], "b": [4, 2, 1.25]},
    })

    def completed():
        status = request_json(base, f"/jobs/{job['id']}")
        if isinstance(status, dict):
            if "Failed" in status:
                raise RuntimeError(f"job failed: {status}")
            return status.get("Completed")
        return None

    output = wait_until(completed, processes)
    if not output["success"] or output["result"] != {
        "values": [5.0, 0.0, 1.75],
    }:
        raise RuntimeError(f"unexpected result: {output}")
    print("Broker/provider smoke test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--broker-url",
        help="Test an existing broker/provider stack instead of starting one",
    )
    args = parser.parse_args()
    if args.broker_url:
        verify_job(args.broker_url.rstrip("/"), [])
        return

    root = Path(__file__).resolve().parents[1]
    processes = []
    # Let the OS select a free local port rather than require the default port.
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    base = f"http://127.0.0.1:{port}"

    with tempfile.TemporaryFile(mode="w+") as logs:
        try:
            processes.append(subprocess.Popen(
                [
                    str(root / "target/debug/broker"),
                    "start",
                    "--port",
                    str(port),
                ],
                stdout=logs,
                stderr=logs,
                cwd=root,
            ))

            def healthy():
                with urllib.request.urlopen(
                    base + "/health", timeout=2,
                ) as response:
                    return response.read() == b"ok"

            wait_until(healthy, processes)
            processes.append(subprocess.Popen(
                [
                    str(root / "target/debug/provider"),
                    "--broker",
                    base,
                    "--runtime",
                    "cpu",
                    "--poll-interval-ms",
                    "100",
                ],
                stdout=logs,
                stderr=logs,
                cwd=root,
            ))
            verify_job(base, processes)
        finally:
            # Reap children even when readiness, execution, or assertions fail.
            for process in processes:
                if process.poll() is None:
                    process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
            logs.seek(0)
            print(logs.read())


if __name__ == "__main__":
    main()
