// Broker requests over fetch (default) or XMLHttpRequest (?http=xhr).
interface SendInit {
    method?: string;
    headers?: Record<string, string>;
    body?: string | Blob | ArrayBuffer;
}

const timeout_ms = 10_000;

// Workers can't see the page URL, so main.ts passes the choice as their name.
export const http_client =
    new URLSearchParams(location.search).get("http") ?? self.name;

export const send = http_client === "xhr" ? send_xhr : send_fetch;

function send_fetch(path: string, init: SendInit = {}): Promise<Response> {
    return fetch(path, { ...init, signal: AbortSignal.timeout(timeout_ms) });
}

function send_xhr(path: string, init: SendInit = {}): Promise<Response> {
    return new Promise((resolve, reject) => {
        const xhr = new XMLHttpRequest();
        xhr.open(init.method ?? "GET", path);
        xhr.timeout = timeout_ms;
        xhr.responseType = "arraybuffer";
        for (const [name, value] of Object.entries(init.headers ?? {})) {
            xhr.setRequestHeader(name, value);
        }
        xhr.onload = () => resolve(new Response(
            xhr.status === 204 ? null : xhr.response,
            { status: xhr.status },
        ));
        xhr.onerror = () => reject(new Error(`Request failed: ${path}`));
        xhr.ontimeout = () => reject(new Error(`Request timed out: ${path}`));
        xhr.send(init.body);
    });
}