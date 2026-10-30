"""Broker operations shared by orchestration and load generation."""

import json
import urllib.request

from .config import ROOT


def request(base, path, payload=None, raw=None, timeout=5):
    data = json.dumps(payload).encode() if payload is not None else raw
    content_type = (
        "application/octet-stream" if raw is not None
        else "application/json"
    )
    message = urllib.request.Request(
        base + path, data=data, headers={"Content-Type": content_type},
    )
    with urllib.request.urlopen(message, timeout=timeout) as response:
        return response.read()


def get_json(base, path):
    return json.loads(request(base, path))


def prepare(task, upload):
    """Upload immutable inputs and construct the current execution contract."""
    kind = task["execution"]
    execution = {"kind": kind}
    if kind == "builtin":
        execution.update(
            workload=task["workload"], parameters=task["parameters"],
        )
    else:
        module = upload("/modules", (ROOT / task["module"]).read_bytes())
        execution["module_hash"] = module["hash"]
        if kind == "numeric_rpc":
            execution["rpc"] = {
                "function": task["function"],
                "arguments": task["arguments"],
            }
        else:
            stdin = None
            if task["stdin"]:
                stdin = upload(
                    "/blobs", (ROOT / task["stdin"]).read_bytes(),
                )
            execution.update(
                wasi_version="preview2", args=task["args"], stdin=stdin,
            )
    return {"execution": execution}


def check_outcome(task, outcome, download):
    if task["execution"] == "wasi_command":
        if outcome["kind"] != "exited" or outcome["exit_code"] != 0:
            raise ValueError(f"command failed: {outcome}")
        stdout = download(f"/blobs/{outcome['stdout']['blob_id']}")
        if stdout != (ROOT / task["expected_stdout"]).read_bytes():
            raise ValueError("stdout does not match expected output")
        return len(stdout)
    if outcome["kind"] != "value":
        raise ValueError(f"execution failed: {outcome}")
    if outcome["value"] != task["expected_value"]:
        raise ValueError("value does not match expected output")
    return len(json.dumps(outcome["value"]).encode())
