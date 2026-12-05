// The window's state: the open pack, and Builder's conversation. Builder's
// part is a reducer over app-server notifications, so it stays the same when
// the mock in codex.js is replaced by the real process.

import * as backend from "./backend.js";
import * as codex from "./codex.js";

export const app = $state({
  tab: "mods",
  builderOpen: true,
  setup: null,
});

export const pack = $state({
  name: "",
  mods: [],
  selected: null, // mod name
  proposal: null, // { adds, removes, changes } while Builder waits for a decision
  installing: null, // { done, total, current }
});

export const builder = $state({
  ready: false,
  account: null,
  signingIn: false,
  models: [],
  model: "sol",
  effort: "medium",
  limits: null,
  threads: [],
  threadId: null,
  turns: [],
  working: false,
  activeTurn: null,
});

// --- pack ------------------------------------------------------------------

export async function loadAll() {
  const [p, s] = await Promise.all([backend.loadPack(), backend.setup()]);
  pack.name = p.name;
  pack.mods = p.mods;
  app.setup = s;
}

export function selectMod(name) {
  pack.selected = name;
}

/** Rows for the mod list: the pack with Builder's pending changes threaded in. */
export function listRows() {
  const rows = pack.mods.map((m) => ({ mod: m, change: null }));
  const prop = pack.proposal;
  if (!prop) return rows;
  for (const name of prop.removes) {
    const r = rows.find((x) => x.mod.name === name);
    if (r) r.change = "remove";
  }
  for (const c of prop.changes) {
    const r = rows.find((x) => x.mod.name === c.name);
    if (r) r.change = "change";
  }
  for (const a of prop.adds) {
    const at = rows.findIndex((x) => x.mod.name === a.after);
    rows.splice(at < 0 ? rows.length : at + 1, 0, { mod: a.mod, change: "add" });
  }
  return rows;
}

export function toInstall() {
  return pack.mods.filter((m) => m.enabled && (m.status === "new" || m.status === "update"));
}

export function toggleEnabled(mod) {
  mod.enabled = !mod.enabled;
  if (mod.target === "manual") mod.status = mod.enabled ? "todo" : "disabled";
  else if (!mod.enabled) mod.status = "disabled";
  else if (mod.status === "disabled") mod.status = "installed";
}

export function markStep(mod, done) {
  mod.status = done ? "done" : "todo";
}

/** Plan then apply: download and install everything new. Mocked progress. */
export async function install() {
  const list = toInstall();
  if (!list.length || pack.installing) return;
  const total = list.reduce((n, m) => n + m.files.reduce((s, f) => s + (f.size || 0), 0), 0);
  pack.installing = { done: 0, total, current: list[0].name };
  for (const m of list) {
    pack.installing.current = m.name;
    const size = m.files.reduce((s, f) => s + (f.size || 0), 0);
    const steps = 24;
    for (let i = 0; i < steps; i++) {
      await new Promise((r) => setTimeout(r, 70));
      pack.installing.done += size / steps;
    }
    m.status = "installed";
  }
  pack.installing = null;
}

// --- Builder ---------------------------------------------------------------

export async function initBuilder() {
  codex.on(onMessage);
  const [acct, models, limits, threads] = await Promise.all([
    codex.readAccount(),
    codex.listModels(),
    codex.readRateLimits(),
    codex.listThreads(),
  ]);
  builder.account = acct.account;
  builder.models = models.data;
  builder.limits = limits.rateLimits;
  builder.threads = threads.data;
  const saved = JSON.parse(localStorage.getItem("pip.builder") || "{}");
  if (saved.model && builder.models.some((m) => m.id === saved.model)) builder.model = saved.model;
  if (saved.effort) builder.effort = saved.effort;
  builder.ready = true;
}

export function remember() {
  localStorage.setItem("pip.builder", JSON.stringify({ model: builder.model, effort: builder.effort }));
}

export async function openThread(threadId) {
  builder.threadId = threadId;
  const { turns } = await codex.readThread(threadId);
  builder.turns = turns;
  const pending = turns.findLast((t) => t.approval?.state === "pending");
  pack.proposal = pending ? pending.approval.proposal : null;
}

export function newThread() {
  builder.threadId = null;
  builder.turns = [];
  pack.proposal = null;
}

export async function signIn() {
  builder.signingIn = true;
  await codex.login();
}

export async function signOut() {
  await codex.logout();
}

export async function send(text) {
  text = text.trim();
  if (!text || builder.working) return;
  if (!builder.threadId) {
    const tid = `thr_${Date.now().toString(36)}`;
    builder.threads.unshift({ id: tid, preview: text.slice(0, 60), updatedAt: Date.now() / 1000 });
    builder.threadId = tid;
  }
  builder.working = true;
  pendingUserText = text;
  await codex.startTurn(builder.threadId, text, { model: builder.model, effort: builder.effort });
}

export function stop() {
  codex.interrupt();
}

let pendingUserText = "";

const currentTurn = () => builder.turns.find((t) => t.id === builder.activeTurn);
const findItem = (itemId) => currentTurn()?.items.find((i) => i.id === itemId);

function onMessage(msg) {
  const p = msg.params;
  switch (msg.method) {
    case "turn/started":
      builder.turns.push({
        id: p.turn.id,
        status: "inProgress",
        startedAt: Date.now(),
        items: [{ type: "userMessage", id: `u_${p.turn.id}`, content: [{ type: "text", text: pendingUserText }] }],
      });
      builder.activeTurn = p.turn.id;
      builder.working = true;
      break;
    case "item/started":
      currentTurn()?.items.push(structuredClone(p.item));
      break;
    case "item/agentMessage/delta": {
      const it = findItem(p.itemId);
      if (it) it.text += p.delta;
      break;
    }
    case "item/reasoning/summaryTextDelta": {
      const it = findItem(p.itemId);
      if (it) it.summary[it.summary.length - 1] += p.delta;
      break;
    }
    case "item/commandExecution/outputDelta": {
      const it = findItem(p.itemId);
      if (it) it.aggregatedOutput = (it.aggregatedOutput || "") + p.delta;
      break;
    }
    case "item/completed": {
      const t = currentTurn();
      const i = t?.items.findIndex((x) => x.id === p.item.id) ?? -1;
      if (i >= 0) t.items[i] = { ...t.items[i], ...p.item };
      break;
    }
    case "turn/completed": {
      const t = builder.turns.find((x) => x.id === p.turn.id);
      if (t) {
        t.status = p.turn.status;
        t.completedAt = Date.now();
      }
      builder.working = false;
      builder.activeTurn = null;
      break;
    }
    case "account/login/completed":
      builder.signingIn = false;
      break;
    case "account/updated":
      codex.readAccount().then((a) => (builder.account = a.account));
      break;
    case "account/rateLimits/updated":
      builder.limits = p.rateLimits;
      break;
  }
}

/** Accept or discard Builder's pending change to the list. */
export function decide(turn, accept) {
  if (!turn.approval || turn.approval.state !== "pending") return;
  turn.approval.state = accept ? "accepted" : "declined";
  const fc = turn.items.find((i) => i.id === turn.approval.itemId);
  if (fc) fc.status = accept ? "completed" : "declined";
  const prop = turn.approval.proposal;
  if (accept && prop) {
    for (const a of prop.adds) {
      const at = pack.mods.findIndex((m) => m.name === a.after);
      pack.mods.splice(at < 0 ? pack.mods.length : at + 1, 0, structuredClone($state.snapshot(a.mod)));
    }
    pack.mods = pack.mods.filter((m) => !prop.removes.includes(m.name));
  }
  if (turn.approval.requestId) codex.respond(turn.approval.requestId, { decision: accept ? "accept" : "decline" });
  pack.proposal = null;
}

export function findPendingTurn() {
  return builder.turns.findLast((t) => t.approval?.state === "pending");
}
