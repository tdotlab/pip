// Local Whisper speech-to-text for Builder. Captures mic audio via
// getUserMedia, tracks a rolling CodexLab-style level history for the
// composer waveform, resamples to 16 kHz mono PCM, and transcribes locally
// using onnx-community/whisper-*.en in a Web Worker.

const STORAGE_KEY = "pip.voiceModel";
const BAR_COUNT = 48;
const SAMPLE_INTERVAL_MS = 55;
const TARGET_SAMPLE_RATE = 16000;
const MAX_RECORDING_MS = 5 * 60 * 1000;

export const VOICE_MODELS = [
  {
    id: "base",
    label: "Accurate (base.en)",
    size: "~75–145 MB",
    hint: "Better with mod names and acronyms",
  },
  {
    id: "tiny",
    label: "Fast (tiny.en)",
    size: "~40–85 MB",
    hint: "Lighter download, quicker on CPU",
  },
];

function readSavedModel() {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    return saved === "tiny" ? "tiny" : "base";
  } catch {
    return "base";
  }
}

export const voice = $state({
  status: "idle", // "idle" | "starting" | "recording" | "loading" | "transcribing"
  model: readSavedModel(),
  modelReady: false,
  device: null, // "webgpu" | "wasm" | null
  downloadProgress: 0,
  elapsedMs: 0,
  levels: Array(BAR_COUNT).fill(0.08),
  error: null,
});

let worker = null;
let nextId = 1;
let sessionSeq = 0;
let autoStopCb = null;
const pending = new Map();

let stream = null;
let recorder = null;
let chunks = [];
let audioCtx = null;
let analyser = null;
let timeData = null;
let sampleTimerId = 0;
let timerId = 0;
let startedAt = 0;
let levelHistory = Array(BAR_COUNT).fill(0.08);

function ensureWorker() {
  if (worker) return worker;
  worker = new Worker(new URL("./speech.worker.js", import.meta.url), { type: "module" });
  worker.onmessage = (event) => {
    const msg = event.data;
    if (!msg) return;

    if (msg.type === "progress") {
      if (msg.modelKey === voice.model) {
        voice.downloadProgress = msg.progress;
      }
      return;
    }

    if (msg.type === "ready") {
      if (msg.modelKey === voice.model) {
        voice.modelReady = true;
        voice.device = msg.device;
        voice.downloadProgress = 100;
      }
      return;
    }

    if (msg.type === "transcribing") {
      voice.device = msg.device;
      if (voice.status === "loading") {
        voice.status = "transcribing";
      }
      return;
    }

    if (msg.type === "result" || msg.type === "error") {
      const job = pending.get(msg.id);
      if (!job) return;
      pending.delete(msg.id);
      if (msg.type === "result") job.resolve(msg);
      else job.reject(new Error(msg.message || "Transcription failed."));
    }
  };
  worker.onerror = (err) => {
    const message = err?.message || "Speech worker failed to load.";
    const dead = worker;
    worker = null;
    try {
      dead?.terminate();
    } catch {
      // Ignore worker termination failures.
    }
    voice.modelReady = false;
    voice.device = null;
    for (const job of pending.values()) {
      job.reject(new Error(message));
    }
    pending.clear();
  };
  return worker;
}

export function setVoiceModel(id) {
  if (voice.status !== "idle") return;
  const next = id === "tiny" ? "tiny" : "base";
  if (voice.model === next) return;
  voice.model = next;
  voice.modelReady = false;
  voice.device = null;
  voice.downloadProgress = 0;
  // Drop any idle warmup worker so an in-flight download of the old model does not block the new one.
  if (worker && pending.size === 0) {
    try {
      worker.terminate();
    } catch {
      // Ignore termination failures.
    }
    worker = null;
  }
  try {
    localStorage.setItem(STORAGE_KEY, next);
  } catch {
    // Ignore storage errors in restricted environments.
  }
}

export function clearVoiceError() {
  voice.error = null;
}

function mapMicError(err) {
  const name = err?.name || "";
  if (name === "NotAllowedError" || name === "PermissionDeniedError") {
    return "Microphone access was blocked. Allow microphone permission in Windows Privacy settings (or reset site permissions) and try again.";
  }
  if (name === "NotFoundError" || name === "DevicesNotFoundError") {
    return "No microphone was found. Connect or enable an input device in Windows Sound settings.";
  }
  if (name === "NotReadableError" || name === "TrackStartError") {
    return "Your microphone is busy in another app. Close it there and try again.";
  }
  return `Couldn't start microphone: ${err?.message ?? err}`;
}

function mapTranscribeError(err) {
  const msg = String(err?.message ?? err);
  if (/fetch|network|failed to fetch|load|offline|huggingface|err_/i.test(msg)) {
    return "Couldn't download the local Whisper model. Check your internet connection and try again, or press Win+H for Windows Voice Typing.";
  }
  return `Speech recognition failed: ${msg}`;
}

function pickMimeType() {
  if (typeof MediaRecorder === "undefined") return "";
  for (const type of ["audio/webm;codecs=opus", "audio/webm", "audio/mp4"]) {
    if (MediaRecorder.isTypeSupported(type)) return type;
  }
  return "";
}

function resetLevels() {
  levelHistory = Array(BAR_COUNT).fill(0.08);
  voice.levels = [...levelHistory];
}

function releaseCapture() {
  if (sampleTimerId) {
    clearInterval(sampleTimerId);
    sampleTimerId = 0;
  }
  if (timerId) {
    clearInterval(timerId);
    timerId = 0;
  }
  if (stream) {
    for (const track of stream.getTracks()) {
      try {
        track.stop();
      } catch {
        // Ignore track stop failures.
      }
    }
    stream = null;
  }
  if (audioCtx) {
    audioCtx.close().catch(() => {});
    audioCtx = null;
  }
  analyser = null;
  timeData = null;
  resetLevels();
}

function sampleLevel() {
  if (!analyser || !timeData || voice.status !== "recording") return;
  analyser.getByteTimeDomainData(timeData);
  let sumSq = 0;
  for (let i = 0; i < timeData.length; i++) {
    const centered = (timeData[i] - 128) / 128;
    sumSq += centered * centered;
  }
  const rms = Math.sqrt(sumSq / timeData.length);
  // Map typical mic RMS (0.005..0.32) smoothly to 0.08..1.0, newest on the right.
  const norm = Math.max(0.08, Math.min(1, Math.pow(rms * 4.5, 0.72)));
  levelHistory = [...levelHistory.slice(1), norm];
  voice.levels = levelHistory;
}

export async function startRecording(onAutoStop = null) {
  if (voice.status !== "idle") return;
  const mySeq = ++sessionSeq;
  autoStopCb = onAutoStop;
  voice.error = null;

  if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
    voice.error = "Microphone capture isn't available in this window. Press Win+H to use Windows Voice Typing.";
    return;
  }

  voice.status = "starting";

  // Warm up / download the local Whisper model while the user speaks.
  try {
    ensureWorker().postMessage({ type: "warmup", modelKey: voice.model });
  } catch {
    // Worker failures will surface clearly when transcribing.
  }

  let acquired = null;
  try {
    acquired = await navigator.mediaDevices.getUserMedia({
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
        channelCount: 1,
      },
    });
  } catch (err) {
    if (mySeq === sessionSeq) {
      releaseCapture();
      voice.status = "idle";
      voice.error = mapMicError(err);
    }
    return;
  }

  if (mySeq !== sessionSeq) {
    for (const t of acquired.getTracks()) {
      try {
        t.stop();
      } catch {}
    }
    return;
  }

  stream = acquired;
  for (const track of stream.getTracks()) {
    track.onended = () => {
      if (mySeq === sessionSeq && voice.status === "recording") {
        cancelRecording();
        voice.error = "Microphone input was disconnected.";
      }
    };
  }

  try {
    const Ctx = window.AudioContext || window.webkitAudioContext;
    if (Ctx) {
      audioCtx = new Ctx();
      if (audioCtx.state === "suspended") {
        await audioCtx.resume().catch(() => {});
      }
      if (mySeq !== sessionSeq || !stream || !audioCtx) return;
      const source = audioCtx.createMediaStreamSource(stream);
      analyser = audioCtx.createAnalyser();
      analyser.fftSize = 256;
      source.connect(analyser);
      timeData = new Uint8Array(analyser.fftSize);
    }

    if (mySeq !== sessionSeq || !stream) return;

    const mimeType = pickMimeType();
    chunks = [];
    recorder = mimeType ? new MediaRecorder(stream, { mimeType }) : new MediaRecorder(stream);
    recorder.ondataavailable = (e) => {
      if (e.data && e.data.size > 0) chunks.push(e.data);
    };
    recorder.onerror = () => {
      if (mySeq === sessionSeq && voice.status === "recording") {
        cancelRecording();
        voice.error = "Microphone recording encountered an audio error.";
      }
    };
    recorder.start(120);

    resetLevels();
    startedAt = Date.now();
    voice.elapsedMs = 0;
    voice.status = "recording";
    timerId = setInterval(() => {
      voice.elapsedMs = Date.now() - startedAt;
      if (voice.elapsedMs >= MAX_RECORDING_MS && voice.status === "recording") {
        const cb = autoStopCb;
        autoStopCb = null;
        if (cb) cb();
        else cancelRecording();
      }
    }, 100);
    if (analyser) {
      sampleTimerId = setInterval(sampleLevel, SAMPLE_INTERVAL_MS);
    }
  } catch (err) {
    releaseCapture();
    recorder = null;
    chunks = [];
    if (mySeq === sessionSeq) {
      voice.status = "idle";
      voice.error = `Couldn't start audio capture: ${err?.message ?? err}`;
    }
  }
}

export function cancelRecording() {
  if (voice.status === "idle") return;
  sessionSeq++;
  autoStopCb = null;
  const rec = recorder;
  recorder = null;
  chunks = [];
  if (rec && rec.state !== "inactive") {
    try {
      rec.onstop = null;
      rec.onerror = null;
      rec.stop();
    } catch {
      // Ignore stop error on cancel.
    }
  }
  releaseCapture();
  for (const [id, job] of pending.entries()) {
    pending.delete(id);
    job.reject(new Error("cancelled"));
  }
  voice.elapsedMs = 0;
  voice.status = "idle";
}

async function decodeTo16kMono(blob) {
  const Ctx = window.AudioContext || window.webkitAudioContext;
  if (!Ctx) throw new Error("Web Audio API is unavailable in this environment.");

  const decodeCtx = new Ctx();
  try {
    const buf = await blob.arrayBuffer();
    const decoded = await decodeCtx.decodeAudioData(buf);
    if (decoded.duration < 0.25) {
      return { audio: null, tooQuiet: true };
    }
    const frameCount = Math.max(1, Math.ceil(decoded.duration * TARGET_SAMPLE_RATE));
    const offline = new OfflineAudioContext(1, frameCount, TARGET_SAMPLE_RATE);
    const src = offline.createBufferSource();
    src.buffer = decoded;
    src.connect(offline.destination);
    src.start(0);
    const rendered = await offline.startRendering();
    const pcm = rendered.getChannelData(0);

    let sumSq = 0;
    for (let i = 0; i < pcm.length; i++) {
      sumSq += pcm[i] * pcm[i];
    }
    const rms = Math.sqrt(sumSq / pcm.length);
    if (rms < 0.0025) {
      return { audio: null, tooQuiet: true };
    }
    return { audio: new Float32Array(pcm), tooQuiet: false };
  } finally {
    await decodeCtx.close().catch(() => {});
  }
}

export async function stopAndTranscribe() {
  if (voice.status !== "recording" || !recorder) return null;
  const mySeq = sessionSeq;
  autoStopCb = null;
  const rec = recorder;
  const localChunks = chunks;
  recorder = null;
  chunks = [];

  const blob = await new Promise((resolve) => {
    if (rec.state === "inactive") {
      resolve(new Blob(localChunks, { type: rec.mimeType || "audio/webm" }));
      return;
    }
    rec.onstop = () => resolve(new Blob(localChunks, { type: rec.mimeType || "audio/webm" }));
    try {
      rec.stop();
    } catch {
      resolve(new Blob(localChunks, { type: rec.mimeType || "audio/webm" }));
    }
  });

  // Turn off the Windows microphone indicator immediately after stopping capture.
  releaseCapture();
  if (mySeq !== sessionSeq) return null;

  if (!blob || blob.size < 256) {
    voice.elapsedMs = 0;
    voice.status = "idle";
    voice.error = "Didn't pick up speech — check your microphone and try again.";
    return null;
  }

  voice.status = voice.modelReady ? "transcribing" : "loading";

  try {
    const { audio, tooQuiet } = await decodeTo16kMono(blob);
    if (mySeq !== sessionSeq) return null;
    if (tooQuiet || !audio) {
      voice.elapsedMs = 0;
      voice.status = "idle";
      voice.error = "Didn't pick up speech — check your microphone and try again.";
      return null;
    }

    const w = ensureWorker();
    const id = nextId++;
    const res = await new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      w.postMessage({ type: "transcribe", id, modelKey: voice.model, audio }, [audio.buffer]);
    });

    if (mySeq !== sessionSeq) return null;
    voice.elapsedMs = 0;
    voice.status = "idle";

    const text = res.text?.trim() || "";
    if (!text) {
      voice.error = "No speech detected in that clip.";
      return null;
    }
    return text;
  } catch (err) {
    if (mySeq !== sessionSeq || err?.message === "cancelled") {
      return null;
    }
    voice.elapsedMs = 0;
    voice.status = "idle";
    voice.error = mapTranscribeError(err);
    return null;
  }
}
