// Reuse this tab's identity, but check for sessionStorage copied by tab duplication.
export async function resolve_worker_id(): Promise<string> {
    let worker_id = sessionStorage.getItem("provider_worker_id")
        ?? crypto.randomUUID();
    const page_id = crypto.randomUUID();
    const channel = new BroadcastChannel("provider_identity");
    let checking = true;

    channel.onmessage = (event) => {
        const message = event.data;
        if (message?.worker_id !== worker_id) return;

        // if another tab is probing, respond with worker_id to indicate that it is in use.
        if (message.type === "probe") {
            channel.postMessage({
                type: "occupied",
                worker_id,
                page_id: message.page_id,
            });
        // if we are checking and another tab is occupying the worker_id, generate a new worker_id to avoid duplication.
        } else if (
            checking
            && message.type === "occupied"
            && message.page_id === page_id
        ) {
            worker_id = crypto.randomUUID();
        }
    };

    channel.postMessage({
        type: "probe",
        worker_id,
        page_id
    });
    // Allow live tabs to respond before registering. It's best effort; suspended tabs may miss this.
    await new Promise((resolve) => setTimeout(resolve, 250));
    checking = false;
    sessionStorage.setItem("provider_worker_id", worker_id);
    return worker_id;
}
