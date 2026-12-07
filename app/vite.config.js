import fs from "node:fs";
import path from "node:path";
import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// Tauri sets TAURI_DEV_HOST when developing against another device.
const host = process.env.TAURI_DEV_HOST;

function findOrtAssets() {
  const candidates = [
    path.resolve("node_modules/onnxruntime-web/dist"),
    path.resolve("node_modules/@huggingface/transformers/dist"),
  ];
  const wanted = "ort-wasm-simd-threaded.asyncify.mjs";
  const files = new Map();
  for (const dir of candidates) {
    if (!fs.existsSync(dir)) continue;
    const candidate = path.join(dir, wanted);
    if (fs.existsSync(candidate) && !files.has(wanted)) {
      files.set(wanted, candidate);
    }
  }
  return files;
}

function copyOrtAssets() {
  return {
    name: "pip-ort-assets",
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const cleanUrl = (req.url || "").split("?")[0];
        if (!cleanUrl.startsWith("/ort/")) return next();
        const name = path.basename(cleanUrl.slice(5));
        const assets = findOrtAssets();
        const file = assets.get(name);
        if (!file || !fs.existsSync(file)) return next();
        res.setHeader(
          "Content-Type",
          name.endsWith(".wasm") ? "application/wasm" : "text/javascript; charset=utf-8",
        );
        fs.createReadStream(file).pipe(res);
      });
    },
    closeBundle() {
      const outDir = path.resolve("dist/ort");
      const assets = findOrtAssets();
      if (!assets.size) return;
      fs.mkdirSync(outDir, { recursive: true });
      for (const [name, src] of assets) {
        fs.copyFileSync(src, path.join(outDir, name));
      }
    },
  };
}

export default defineConfig({
  plugins: [svelte(), copyOrtAssets()],
  clearScreen: false,
  build: { target: "es2022", outDir: "dist" },
  worker: { format: "es" },
  server: {
    port: 1430,
    strictPort: true,
    host: host || "127.0.0.1",
    hmr: host ? { protocol: "ws", host, port: 1431 } : undefined,
    watch: { ignored: ["**/src-tauri/**"] },
  },
});
