// Builder runs on Codex through `codex app-server`, JSON-RPC over stdio. The
// Tauri side (app/src-tauri/src/codex.rs) only starts the process and passes
// lines both ways; this file owns the protocol: request ids, the handshake,
// and answers to the server's own requests. In a plain browser the same
// functions come from mock/codex.js.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { inApp } from "./backend.js";
import * as mock from "./mock/codex.js";

const listeners = new Set();
const pending = new Map(); // request id -> { resolve, reject }
let nextId = 1;
let connecting = null;
let listening = false;

const emit = (msg) => listeners.forEach((fn) => fn(msg));

const send = (msg) => invoke("codex_send", { line: JSON.stringify(msg) });

/** A request; methods that take no parameters are sent without any. */
function rpc(method, params) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    send(params === undefined ? { id, method } : { id, method, params }).catch((e) => {
      pending.delete(id);
      reject(e);
    });
  });
}

function receive(line) {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }
  if (msg.id != null && !msg.method) {
    // A response to one of ours.
    const p = pending.get(msg.id);
    pending.delete(msg.id);
    if (!p) return;
    if (msg.error) p.reject(new Error(msg.error.message ?? JSON.stringify(msg.error)));
    else p.resolve(msg.result);
  } else if (msg.id != null) {
    answer(msg);
  } else if (msg.method) {
    emit(msg);
  }
}

// Builder runs with approvals off (Pip shows its edit as a proposal instead),
// so the server should not ask. If it does, say no rather than leave a turn
// hanging on a question nobody can see.
function answer({ id, method }) {
  const decline = /requestApproval$|^applyPatchApproval$|^execCommandApproval$/.test(method);
  const msg = decline
    ? { id, result: { decision: "decline" } }
    : { id, error: { code: -32601, message: `Pip does not handle ${method}` } };
  send(msg).catch(() => {});
}

/**
 * Start Codex and do the handshake. Resolves to { version, pipnv, error }:
 * version is null when Codex is not installed, pipnv whether Builder can run
 * Pip's command line.
 */
async function connectReal() {
  connecting ??= (async () => {
    if (!listening) {
      listening = true;
      await listen("codex", (e) => receive(e.payload));
      await listen("codex-exit", () => {
        for (const p of pending.values()) p.reject(new Error("Codex stopped"));
        pending.clear();
        connecting = null;
        emit({ method: "pip/codexExited", params: {} });
      });
    }
    const info = await invoke("codex_start");
    if (!info.version || info.error) {
      connecting = null;
      return info;
    }
    try {
      await rpc("initialize", {
        clientInfo: { name: "pip", title: "Pip", version: "0.1.0" },
        capabilities: { experimentalApi: true },
      });
      await send({ method: "initialized" });
    } catch (e) {
      // The page reloaded while Codex kept running: it is already set up.
      if (!/already initialized/i.test(String(e?.message ?? e))) return { ...info, error: String(e?.message ?? e) };
    }
    return info;
  })();
  return connecting;
}

/** What Builder may do: edit files in the pack folder, run commands, use the network. */
const permissions = {
  approvalPolicy: "never",
  sandbox: "workspace-write",
  config: { sandbox_workspace_write: { network_access: true } },
};

const real = {
  connect: connectReal,
  on(fn) {
    listeners.add(fn);
    return () => listeners.delete(fn);
  },
  readAccount: () => rpc("account/read", { refreshToken: false }),
  login: () => rpc("account/login/start", { type: "chatgpt" }),
  cancelLogin: (loginId) => rpc("account/login/cancel", { loginId }),
  logout: () => rpc("account/logout"),
  listModels: () => rpc("model/list", {}),
  readRateLimits: () => rpc("account/rateLimits/read"),
  /** Builder's conversations about this pack: the ones started in its folder. */
  listThreads: (cwd) => rpc("thread/list", { cwd, limit: 30, sortKey: "updated_at" }),
  startThread: ({ cwd, instructions, model }) =>
    rpc("thread/start", { cwd, model, developerInstructions: instructions, ...permissions }),
  resumeThread: (threadId, { cwd, instructions, model }) =>
    rpc("thread/resume", { threadId, cwd, model, developerInstructions: instructions, ...permissions }),
  startTurn: (threadId, text, { model, effort }) =>
    rpc("turn/start", { threadId, input: [{ type: "text", text, text_elements: [] }], model, effort }),
  interrupt: (threadId, turnId) => rpc("turn/interrupt", { threadId, turnId }),
};

const api = inApp ? real : mock;

export const { connect, on, readAccount, login, cancelLogin, logout, listModels, readRateLimits, listThreads, startThread, resumeThread, startTurn, interrupt } = api;
