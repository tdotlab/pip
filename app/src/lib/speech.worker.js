import { pipeline, env } from "@huggingface/transformers";
import ortWasmUrl from "onnxruntime-web/ort-wasm-simd-threaded.asyncify.wasm?url";

env.allowLocalModels = false;
env.useBrowserCache = true;
env.backends.onnx.wasm.wasmPaths = {
  mjs: new URL("/ort/ort-wasm-simd-threaded.asyncify.mjs", self.location.origin).href,
  wasm: new URL(ortWasmUrl, self.location.origin).href,
};
env.backends.onnx.wasm.numThreads = self.crossOriginIsolated
  ? Math.min(4, navigator.hardwareConcurrency || 2)
  : 1;

const MODELS = {
  base: "onnx-community/whisper-base.en",
  tiny: "onnx-community/whisper-tiny.en",
};

const ARTIFACT_RE =
  /\[(?:BLANK_AUDIO|MUSIC|INAUDIBLE|SILENCE|APPLAUSE|LAUGHTER)\]|\((?:silence|upbeat music|music|inaudible|applause|laughter)\)/gi;

let loaded = null; // { key, device, pipe }
let loadingKey = null;
let loadingPromise = null;
let webgpuDisabled = false;

function cleanTranscript(raw) {
  return String(raw || "")
    .replace(ARTIFACT_RE, " ")
    .replace(/\s+/g, " ")
    .trim();
}

async function hasWebGpu() {
  try {
    if (typeof navigator === "undefined" || !("gpu" in navigator)) return false;
    const adapter = await navigator.gpu.requestAdapter();
    return !!adapter;
  } catch {
    return false;
  }
}

async function disposeLoaded() {
  if (!loaded) return;
  try {
    await loaded.pipe.dispose?.();
  } catch {
    // Ignore disposal errors when switching models or falling back.
  }
  loaded = null;
}

async function loadModel(modelKey, forceWasm = false) {
  const modelId = MODELS[modelKey] || MODELS.base;
  if (loaded && (loaded.key !== modelKey || (forceWasm && loaded.device === "webgpu"))) {
    await disposeLoaded();
  }

  const files = new Map();
  let maxProgress = 0;

  const progress_callback = (ev) => {
    if (!ev || !ev.file) return;
    if (ev.status === "initiate") {
      if (!files.has(ev.file)) files.set(ev.file, { loaded: 0, total: ev.total || 0 });
    } else if (ev.status === "progress") {
      const prev = files.get(ev.file) || { loaded: 0, total: 0 };
      const total = ev.total || prev.total || 0;
      const loadedBytes = typeof ev.loaded === "number" ? ev.loaded : Math.round(((ev.progress || 0) / 100) * total);
      files.set(ev.file, { loaded: loadedBytes, total });
    } else if (ev.status === "done") {
      const prev = files.get(ev.file) || { loaded: 0, total: 0 };
      const total = prev.total || 1;
      files.set(ev.file, { loaded: total, total });
    } else {
      return;
    }

    let sumLoaded = 0;
    let sumTotal = 0;
    for (const f of files.values()) {
      if (f.total > 0) {
        sumLoaded += Math.min(f.loaded, f.total);
        sumTotal += f.total;
      }
    }
    if (sumTotal > 0) {
      const pct = Math.min(99, Math.round((sumLoaded / sumTotal) * 100));
      if (pct > maxProgress) {
        maxProgress = pct;
        self.postMessage({ type: "progress", modelKey, progress: pct });
      }
    }
  };

  let device = "wasm";
  let pipe = null;

  if (!forceWasm && !webgpuDisabled && (await hasWebGpu())) {
    try {
      pipe = await pipeline("automatic-speech-recognition", modelId, {
        device: "webgpu",
        dtype: {
          encoder_model: "fp32",
          decoder_model_merged: "q4",
        },
        progress_callback,
      });
      device = "webgpu";
    } catch {
      pipe = null;
      files.clear();
      maxProgress = 0;
      self.postMessage({ type: "progress", modelKey, progress: 0 });
    }
  }

  if (!pipe) {
    pipe = await pipeline("automatic-speech-recognition", modelId, {
      device: "wasm",
      dtype: "q8",
      progress_callback,
    });
    device = "wasm";
  }

  loaded = { key: modelKey, device, pipe };
  self.postMessage({ type: "progress", modelKey, progress: 100 });
  self.postMessage({ type: "ready", modelKey, device });
  return loaded;
}

async function ensurePipeline(modelKey, forceWasm = false) {
  if (loaded && loaded.key === modelKey && (!forceWasm || loaded.device === "wasm")) {
    self.postMessage({ type: "ready", modelKey, device: loaded.device });
    return loaded;
  }
  if (loadingPromise && loadingKey === modelKey && !forceWasm) return loadingPromise;

  if (loadingPromise) {
    try {
      await loadingPromise;
    } catch {
      // Previous load failed; proceed with the new model key.
    }
    if (loaded && loaded.key === modelKey && (!forceWasm || loaded.device === "wasm")) {
      self.postMessage({ type: "ready", modelKey, device: loaded.device });
      return loaded;
    }
  }

  loadingKey = modelKey;
  loadingPromise = loadModel(modelKey, forceWasm).finally(() => {
    loadingPromise = null;
    loadingKey = null;
  });
  return loadingPromise;
}

self.addEventListener("message", async (event) => {
  const msg = event.data;
  if (!msg) return;

  if (msg.type === "warmup") {
    try {
      await ensurePipeline(msg.modelKey || "base");
    } catch (err) {
      self.postMessage({ type: "warmup-error", message: String(err?.message ?? err) });
    }
    return;
  }

  if (msg.type === "transcribe") {
    const { id, modelKey = "base", audio } = msg;
    try {
      let entry = await ensurePipeline(modelKey);
      self.postMessage({ type: "transcribing", id, device: entry.device });
      let out;
      try {
        out = await entry.pipe(audio, {
          chunk_length_s: 30,
          stride_length_s: 5,
          return_timestamps: false,
        });
      } catch (err) {
        if (entry.device !== "webgpu") throw err;
        // WebGPU runtime failure (device lost / TDR): fall back cleanly to WASM.
        webgpuDisabled = true;
        await disposeLoaded();
        entry = await ensurePipeline(modelKey, true);
        self.postMessage({ type: "transcribing", id, device: entry.device });
        out = await entry.pipe(audio, {
          chunk_length_s: 30,
          stride_length_s: 5,
          return_timestamps: false,
        });
      }
      const text = cleanTranscript(out?.text);
      self.postMessage({ type: "result", id, text, device: entry.device });
    } catch (err) {
      self.postMessage({ type: "error", id, message: String(err?.message ?? err) });
    }
  }
});
