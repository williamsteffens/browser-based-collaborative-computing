"""Upload and execute a WASI command through the broker."""

import argparse
import json
import sys
import time
import urllib.request
from pathlib import Path


def request(base, path, data=None, content_type="application/json"):
    message = urllib.request.Request(
        base + path, data=data, headers={"Content-Type": content_type},
    )
    with urllib.request.urlopen(message, timeout=30) as response:
        return response.read()


def upload(base, path, file, limit):
    if file.stat().st_size > limit:
        raise ValueError(f"{file} exceeds the upload limit")
    return json.loads(request(
        base, path, file.read_bytes(), "application/octet-stream",
    ))


def submit(base, module, input_file, arguments, wasi_version="preview2"):
    module = upload(base, "/modules", module, 16 * 1024 * 1024)
    stdin = None if input_file is None else upload(
        base, "/blobs", input_file, 64 * 1024 * 1024,
    )
    payload = {
        "execution": {
            "kind": "wasi_command", "wasi_version": wasi_version,
            "module_hash": module["hash"], "args": arguments,
            "stdin": stdin,
        },
    }
    return json.loads(request(base, "/jobs", json.dumps(payload).encode()))


def wait(base, job_id, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        status = json.loads(request(base, f"/jobs/{job_id}"))
        if isinstance(status, dict):
            result = status.get("Completed", status.get("Failed"))
            if result is not None:
                return result["outcome"]
        time.sleep(0.25)
    raise TimeoutError("Job did not finish before the client deadline")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--broker", default="http://127.0.0.1:42069")
    parser.add_argument("--module", type=Path, required=True)
    parser.add_argument(
        "--wasi-version", choices=["preview1", "preview2"],
        default="preview2",
    )
    parser.add_argument("--input", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--timeout", type=float, default=120)
    parser.add_argument("args", nargs=argparse.REMAINDER)
    options = parser.parse_args()
    arguments = options.args
    if arguments[:1] == ["--"]:
        arguments = arguments[1:]
    base = options.broker.rstrip("/")
    job = submit(
        base, options.module, options.input, arguments, options.wasi_version,
    )
    print(f"Submitted job {job['id']}", file=sys.stderr)
    outcome = wait(base, job["id"], options.timeout)
    if outcome["kind"] != "exited":
        raise RuntimeError(f"Execution failed: {outcome}")
    stdout = request(base, f"/blobs/{outcome['stdout']['blob_id']}")
    stderr = request(base, f"/blobs/{outcome['stderr']['blob_id']}")
    sys.stderr.buffer.write(stderr)
    if options.output:
        options.output.write_bytes(stdout)
    else:
        sys.stdout.buffer.write(stdout)
    return min(outcome["exit_code"], 255)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, RuntimeError) as error:
        print(f"submit_wasi: {error}", file=sys.stderr)
        sys.exit(1)
