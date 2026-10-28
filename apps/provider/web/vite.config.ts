import { defineConfig } from "vite";

export default defineConfig({
    base: "/provider/",
    build: { target: "esnext" },
    worker: { format: "es" },
    server: {
        proxy: {
            "/providers": "http://127.0.0.1:42069",
            "/blobs": "http://127.0.0.1:42069",
            "/modules": "http://127.0.0.1:42069",
            "/results": "http://127.0.0.1:42069",
        },
    },
});
