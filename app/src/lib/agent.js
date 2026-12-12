// Builder's back end, as the window sees it. Inside the app each function is
// a Tauri command (app/src-tauri/src/builder/mod.rs) and everything Builder
// does arrives on one `builder` event as { method, params }. In a plain
// browser the same functions come from mock/agent.js.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { inApp } from "./backend.js";
import * as mock from "./mock/agent.js";

const listeners = new Set();
let listening = null;

const real = {
  /** Call `fn({ method, params })` for each notification. */
  async on(fn) {
    listeners.add(fn);
    listening ??= listen("builder", (e) => listeners.forEach((f) => f(e.payload)));
    await listening;
    return () => listeners.delete(fn);
  },
  /** { state: "signedOut" | "signedIn" | "noPlan" | "expired", email, name, welcomed, signingIn, running } */
  status: () => invoke("builder_status"),
  /** Open the ChatGPT sign-in in the browser. Resolves to its URL; the result arrives as account/login/completed. */
  login: (fresh = false) => invoke("builder_login", { fresh }),
  cancelLogin: () => invoke("builder_cancel_login"),
  logout: () => invoke("builder_logout"),
  /** Check an API key with its provider and keep it. `baseUrl` is the provider's address, empty for OpenAI. Rejects with why it was refused. */
  setApiKey: (key, baseUrl = "") => invoke("builder_set_api_key", { key, baseUrl: baseUrl || null }),
  clearApiKey: () => invoke("builder_clear_api_key"),
  welcomed: () => invoke("builder_welcomed"),
  /** [{ id, name }] in OpenAI's order. */
  listModels: () => invoke("builder_models"),
  /** The open pack's conversations: [{ id, preview, updatedAt (seconds) }]. */
  listThreads: () => invoke("builder_threads"),
  /** { id, preview, turns } */
  readThread: (id) => invoke("builder_thread", { id }),
  /** Resolves to { threadId, turnId } once the turn has started. */
  send: ({ threadId, text, model, effort }) => invoke("builder_send", { threadId, text, model, effort }),
  stop: () => invoke("builder_stop"),
};

const api = inApp ? real : mock;

export const { on, status, login, cancelLogin, logout, setApiKey, clearApiKey, welcomed, listModels, listThreads, readThread, send, stop } = api;
