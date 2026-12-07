import "./style.css";
import { resolve_worker_id } from "./identity";
import { http_client, send } from "./http";
import type { WorkResult, WorkUnit } from "./protocol";

const element = (id: string) => document.getElementById(id)!;
const start_button = element("start") as HTMLButtonElement;
const stop_button = element("stop") as HTMLButtonElement;
let worker_id: string;
const identity_ready = resolve_worker_id().then((id) => {
    worker_id = id;
    element("provider").textContent = id;
});
const poll_ms = 1_000;
let running = false;
let active = false;
let completed = 0;
let failed = 0;
let worker: Worker | undefined;

const delay = () => new Promise((resolve) => setTimeout(resolve, poll_ms));

class HttpError extends Error {
    constructor(public status: number, message: string) {
        super(message);
    }
}

async function request(path: string, body?: unknown): Promise<Response> {
    const response = await send(path, {
        method: body === undefined ? "GET" : "POST",
        headers: body === undefined ? {} : {
            "Content-Type": "application/json",
        },
        body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!response.ok) {
        throw new HttpError(response.status, await response.text());
    }
    return response;
}

async function register(): Promise<void> {
    await identity_ready;
    const nav = navigator as Navigator & { deviceMemory?: number; gpu?: any };
    const adapter = await nav.gpu?.requestAdapter().catch(() => null);
    await request("/providers/register", {
        worker_id,
        hostname: new URLSearchParams(location.search).get("name")
            || "browser",
        supports_wasm: true,
        supports_builtins: false,
        resources: {
            platform: "browser",
            cpu_cores: navigator.hardwareConcurrency || 1,
            memory_bytes: nav.deviceMemory ? nav.deviceMemory * 2 ** 30 : null,
            gpu: adapter ? [adapter.info.vendor, adapter.info.architecture].filter(Boolean).join(" ") || null : null,
        },
    });
}

function execute(work: WorkUnit): Promise<WorkResult> {
    worker ??= new Worker(new URL("./wasm-worker.ts", import.meta.url), {
        type: "module",
        name: http_client,
    });
    return new Promise((resolve) => {
        const finish = (
            output: Pick<WorkResult, "success" | "result" | "output_blob">,
        ) => {
            clearTimeout(timeout);
            resolve({
                worker_id,
                work_id: work.id,
                job_id: work.job_id,
                ...output,
            });
        };
        const fail = (message: string) => {
            worker?.terminate();
            worker = undefined;
            finish({ success: false, result: { error: message } });
        };
        const timeout = setTimeout(() => {
            fail("WASM execution exceeded 30 seconds");
        }, 30_000);
        worker!.onmessage = (event) => finish(event.data);
        worker!.onerror = (event) => fail(event.message);
        worker!.postMessage(work);
    });
}

async function run(): Promise<void> {
    if (active) return;
    active = true;
    running = true;
    start_button.disabled = true;
    stop_button.disabled = false;
    let registered = false;
    let pending: WorkResult | undefined;

    // Keep retrying a completed result before accepting another assignment.
    while (running || pending) {
        try {
            if (pending) {
                element("status").textContent = "Submitting result";
                await request("/results", pending);
                if (pending.success) completed += 1;
                else failed += 1;
                element("completed").textContent = String(completed);
                element("failed").textContent = String(failed);
                element("job").textContent = "—";
                pending = undefined;
            } else if (!registered) {
                element("status").textContent = "Connecting";
                await register();
                registered = true;
            } else {
                element("status").textContent = "Waiting for work";
                const response = await request(`/providers/${worker_id}/work`);
                const work: WorkUnit | null = await response.json();
                if (work) {
                    element("job").textContent = work.job_id;
                    element("status").textContent = "Executing";
                    pending = await execute(work);
                    continue;
                }
            }
            element("error").textContent = "";
        } catch (error) {
            element("error").textContent = String(error);
            element("status").textContent = "Retrying connection";
            if (error instanceof HttpError && error.status === 404) {
                registered = false;
            }
            if (error instanceof HttpError && error.status === 409) {
                pending = undefined;
                element("job").textContent = "—";
            }
        }
        await delay();
    }
    worker?.terminate();
    worker = undefined;
    active = false;
    start_button.disabled = false;
    stop_button.disabled = true;
    element("status").textContent = "Stopped";
}

start_button.onclick = () => void run();
stop_button.onclick = () => {
    running = false;
    stop_button.disabled = true;
    element("status").textContent = "Stopping after current job";
};
if (new URLSearchParams(location.search).get("autostart") === "1") {
    void run();
}
