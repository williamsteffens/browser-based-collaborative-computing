"""Sample provider process trees, including dedicated browser subprocesses."""

import time

import psutil


class ResourceMonitor:
    def __init__(self):
        self.workers = {}

    def add(self, name, roots, unavailable_reason=None, role="provider"):
        self.workers[name] = {
            "roots": roots, "previous": {}, "at": None,
            "unavailable_reason": unavailable_reason,
            "role": role,
        }
        self.sample_worker(name)

    def sample_worker(self, name):
        worker = self.workers[name]
        now = time.monotonic()
        row = {
            "worker": name, "cpu_percent": None, "memory_rss_bytes": None,
            "available": False, "error": None,
            "role": worker["role"], "scope": "process_tree",
        }
        try:
            if worker["unavailable_reason"]:
                raise RuntimeError(worker["unavailable_reason"])
            processes = {}
            for root in worker["roots"]:
                for process in [root, *root.children(recursive=True)]:
                    processes[process.pid] = process
            if not processes:
                raise RuntimeError("no provider processes found")
            current = {}
            rss = 0
            for process in processes.values():
                try:
                    with process.oneshot():
                        identity = (process.pid, process.create_time())
                        cpu = process.cpu_times()
                        current[identity] = cpu.user + cpu.system
                        rss += process.memory_info().rss
                except psutil.NoSuchProcess:
                    continue
            if not current:
                raise RuntimeError("provider processes exited")
            previous = worker["previous"]
            if worker["at"] is not None:
                # New children contribute CPU used since their creation.
                delta = sum(
                    max(0, cpu - previous.get(identity, 0))
                    for identity, cpu in current.items()
                )
                row["cpu_percent"] = 100 * delta / (now - worker["at"])
            row.update(memory_rss_bytes=rss, available=True)
            worker.update(previous=current, at=now)
        except (psutil.Error, OSError, RuntimeError) as error:
            row["error"] = str(error)
        return row

    def sample(self):
        return [self.sample_worker(name) for name in self.workers]
