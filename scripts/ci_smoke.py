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
    """Execute the checked-in prime module through the WASI job API."""
    def healthy():
        with urllib.request.urlopen(base + "/health", timeout=2) as response:
            return response.read() == b"ok"

    wait_until(healthy, processes)
    module_path = (
        Path(__file__).resolve().parents[1]
        / "example-jobs/primes/c++/primes.wasm"
    )
    message = urllib.request.Request(
        base + "/modules", data=module_path.read_bytes(),
        headers={"Content-Type": "application/octet-stream"},
    )
    with urllib.request.urlopen(message, timeout=10) as response:
        module = json.load(response)
    job = request_json(base, "/jobs", {
        "module_hash": module["hash"], "args": ["1000"],
    })

    def completed():
        status = request_json(base, f"/jobs/{job['id']}")
        if isinstance(status, dict):
            if "Failed" in status:
                raise RuntimeError(f"job failed: {status}")
            return status.get("Completed")
        return None

    output = wait_until(completed, processes)
    outcome = output["outcome"]
    if outcome["kind"] != "exited" or outcome["exit_code"] != 0:
        raise RuntimeError(f"unexpected result: {output}")
    path = f"/blobs/{outcome['stdout']['blob_id']}"
    with urllib.request.urlopen(base + path, timeout=10) as response:
        if response.read() != b"168\n":
            raise RuntimeError("incorrect prime count")
    print("Broker/provider smoke test passed")


def verify_wasi_job(base, processes, module_path):
    """Check binary stdin/stdout and a terminal command failure."""
    def upload(path, data):
        message = urllib.request.Request(
            base + path, data=data,
            headers={"Content-Type": "application/octet-stream"},
        )
        with urllib.request.urlopen(message, timeout=10) as response:
            return json.load(response)

    module = upload("/modules", module_path.read_bytes())
    for data, expected in [(b"10 23\n", b"33\n"), (b"invalid", None)]:
        stdin = upload("/blobs", data)
        job = request_json(base, "/jobs", {
            "module_hash": module["hash"], "args": [], "stdin": stdin,
        })

        def finished():
            status = request_json(base, f"/jobs/{job['id']}")
            if isinstance(status, dict):
                return status.get("Completed", status.get("Failed"))
            return None

        output = wait_until(finished, processes, timeout=60)
        outcome = output["outcome"]
        if outcome["kind"] != "exited":
            raise RuntimeError(f"unexpected command outcome: {outcome}")
        path = f"/blobs/{outcome['stdout']['blob_id']}"
        with urllib.request.urlopen(base + path, timeout=10) as response:
            stdout = response.read()
        if expected is not None:
            assert outcome["exit_code"] == 0 and stdout == expected
        else:
            assert outcome["exit_code"] != 0 and stdout == b""
    print("WASI command stdin/stdout smoke test passed")


def verify_named_program(base):
    """Upload a named program and receive stdout from an Args-header run."""
    module = (
        Path(__file__).resolve().parents[1]
        / "example-jobs/primes/c++/primes.wasm"
    )
    message = urllib.request.Request(
        base + "/programs/primes-smoke", data=module.read_bytes(),
    )
    with urllib.request.urlopen(message, timeout=10) as response:
        program = json.load(response)
        assert response.status == 201
        assert response.headers["Location"] == program["location"]
    message = urllib.request.Request(
        base + program["location"], headers={"Args": "1000"},
    )
    with urllib.request.urlopen(message, timeout=35) as response:
        assert response.status == 200
        assert response.headers["Exit-Code"] == "0"
        assert response.read() == b"168\n"
    print("Named program upload and execution smoke test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--broker-url",
        help="Test an existing broker/provider stack instead of starting one",
    )
    parser.add_argument("--wasi-module", type=Path)
    args = parser.parse_args()
    if args.broker_url:
        base = args.broker_url.rstrip("/")
        verify_job(base, [])
        verify_named_program(base)
        if args.wasi_module:
            verify_wasi_job(base, [], args.wasi_module)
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
            verify_named_program(base)
            if args.wasi_module:
                verify_wasi_job(base, processes, args.wasi_module)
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
