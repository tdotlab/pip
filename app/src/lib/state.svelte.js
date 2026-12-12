// The window's state: the open pack, and Builder's conversation. Builder's
// part is a reducer over the shell's `builder` notifications, so it is the
// same whether they come from the app or from mock/agent.js.

import * as backend from "./backend.js";
import * as agent from "./agent.js";
import { cancelRecording } from "./speech.svelte.js";

export const app = $state({
  tab: "mods",
  builderOpen: true,
  setup: null, // { game, mo2 } or null when no instance was found
  setupError: null,
  instances: [], // [name, folder] of MO2's global instances
  nexus: null, // { connected, via, name, premium, error }
  packs: [],
  error: null, // the last thing that failed, shown until dismissed
  plugins: null, // the load order and its check (see backend.plugins)
  checking: false, // a load-order check or fix is running
});

export const pack = $state({
  loaded: false,
  name: "",
  description: null,
  path: null,
  planned: false,
  installedPack: null,
  mods: [],
  selected: null, // mod name
  proposal: null, // { adds, removes, changes } while Builder waits for a decision
  installing: null, // { phase, current, done, total }
  report: null, // the last install's report
});

export const builder = $state({
  ready: false,
  auth: "signedOut", // "signedOut" | "signedIn" | "noPlan" (plan use not allowed) | "expired"
  email: null,
  method: null, // "chatgpt" | "apiKey" while signed in
  provider: null, // host of a non-OpenAI key, e.g. "openrouter.ai"
  welcomed: true, // the "You're using your ChatGPT plan" notice was dismissed
  signingIn: null, // the sign-in URL ("" until it is known) while the browser is open
  models: [], // [{ id, name }]
  modelError: null, // why the model list could not be read
  model: null,
  effort: "medium",
  threads: [],
  threadId: null,
  turns: [],
  draft: "",
  working: false,
  activeTurn: null,
});

// --- pack ------------------------------------------------------------------

/** Run a backend call; a failure lands in app.error instead of vanishing. */
async function guard(fn) {
  try {
    return await fn();
  } catch (e) {
    app.error = String(e?.message ?? e);
    return undefined;
  }
}

function applyPack(view) {
  if (!view) return;
  pack.loaded = true;
  pack.name = view.name;
  pack.description = view.description;
  pack.path = view.path;
  pack.planned = view.planned;
  pack.installedPack = view.installedPack;
  pack.mods = view.mods;
  if (pack.selected && !view.mods.some((m) => m.name === pack.selected)) pack.selected = null;
}

export async function loadAll() {
  const [p, s, packs] = await Promise.allSettled([backend.loadPack(), backend.setup(), backend.listPacks()]);
  if (s.status === "fulfilled") applySetup(s.value);
  else app.error ??= String(s.reason?.message ?? s.reason);
  if (p.status === "fulfilled" && p.value) applyPack(p.value);
  else {
    pack.loaded = true;
    if (p.status === "rejected") app.error ??= String(p.reason?.message ?? p.reason);
  }
  if (packs.status === "fulfilled") app.packs = packs.value;
  else app.error ??= String(packs.reason?.message ?? packs.reason);
  refreshNexus();
  refreshPlugins();
}

function applyPlugins(v) {
  // MO2 numbers only the active plugins, in load order.
  let n = 0;
  v.plugins.forEach((p) => (p.index = p.active ? n++ : null));
  app.plugins = { ...v, checkedAt: Date.now() };
}

let pluginRun = 0;

/** Read and check the load order. The error, if any, is the caller's to show. */
export async function refreshPlugins() {
  const run = ++pluginRun;
  app.checking = true;
  try {
    const v = await backend.plugins();
    if (run === pluginRun) applyPlugins(v);
    return null;
  } catch (e) {
    if (run === pluginRun) app.plugins = null;
    return String(e?.message ?? e);
  } finally {
    if (run === pluginRun) app.checking = false;
  }
}

/** Put masters back where they belong; installs nothing. */
export async function fixLoadOrder() {
  if (app.checking || pack.installing) return;
  app.checking = true;
  const run = ++pluginRun;
  const v = await guard(backend.fixLoadOrder);
  if (run !== pluginRun) return;
  app.checking = false;
  if (v) applyPlugins(v);
}

function applySetup(s) {
  if (!s) return;
  app.setup = s.setup;
  app.setupError = s.error;
  app.instances = s.instances;
}

export async function refreshSetup() {
  applySetup(await guard(backend.setup));
}

export async function refreshNexus() {
  app.nexus = (await guard(backend.nexus)) ?? null;
}

export async function chooseInstance(name) {
  const s = await guard(() => backend.chooseInstance(name));
  if (!s) return;
  applySetup(s);
  refreshPlugins();
  await reloadPack();
}

export async function reloadPack() {
  const p = await guard(backend.loadPack);
  if (p) applyPack(p);
}

let switchSeq = 0;

async function switchTo(get) {
  const seq = ++switchSeq;
  const view = await guard(get);
  if (!view || seq !== switchSeq) return;
  applyPack(view);
  const list = await guard(backend.listPacks);
  if (seq !== switchSeq) return;
  if (list) app.packs = list;
  // Builder's conversations and any edit it left belong to the pack.
  newThread();
  await loadThreads();
  if (seq !== switchSeq) return;
  await checkProposal();
}

export const selectPack = (path) => switchTo(() => backend.selectPack(path));
export const openRecipe = () => switchTo(backend.openRecipe);
export const newPack = () => switchTo(backend.newPack);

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
    // Already in the list when the pack was reloaded after Builder's edit.
    const there = rows.find((x) => x.mod.name === a.mod.name);
    if (there) {
      there.change = "add";
      continue;
    }
    const at = a.after == null ? -1 : rows.findIndex((x) => x.mod.name === a.after);
    rows.splice(a.after != null && at < 0 ? rows.length : at + 1, 0, { mod: a.mod, change: "add" });
  }
  return rows;
}

/** Changing the list while Builder's edit waits would mix the two. */
function blockedByProposal() {
  if (!pack.proposal) return false;
  app.error = "Accept or discard Builder's changes first.";
  return true;
}

/** Mods an install would download and install. */
export function toInstall() {
  return pack.mods.filter((m) => m.enabled && (m.status === "new" || m.status === "update"));
}

/** Mods whose tick in MO2 an install would change, with nothing to download. */
export function toApply() {
  return pack.mods.filter((m) => m.changed);
}

export async function toggleEnabled(mod) {
  if (blockedByProposal()) return;
  applyPack(await guard(() => backend.setEnabled(mod.name, !mod.enabled)));
}

export async function markStep(mod, done) {
  if (blockedByProposal()) return;
  applyPack(await guard(() => backend.markStep(mod.name, done)));
}

/** Plan if needed, then download and install, with progress from the shell. */
export async function install() {
  if (pack.installing || blockedByProposal()) return;
  pack.installing = { phase: "plan", current: "", done: 0, total: 0 };
  const r = await guard(() => backend.install((p) => (pack.installing = p)));
  pack.installing = null;
  if (r) {
    pack.report = r.report;
    applyPack(r.pack);
  } else {
    await reloadPack();
  }
  refreshSetup();
  refreshPlugins();
}

export async function play() {
  await guard(backend.play);
}

export async function openFolder(which) {
  await guard(() => backend.openFolder(which));
}

export async function openExternalUrl(url) {
  await guard(() => backend.openUrl(url));
}

// --- Builder ---------------------------------------------------------------
// Builder is Pip's own agent, on the person's ChatGPT plan. It changes the
// list by editing the recipe; after each turn the shell diffs the recipe
// against its state before the turn and the change shows as a proposal.

let pendingUserText = "";
let awaitingNewThread = false;
let earlyEvents = [];
let deciding = false;
let checkRetryTimer = null;
let watcherStarted = false;
let syncingProposal = false;

export const USAGE_URL = "https://chatgpt.com/settings/usage";
export const EFFORTS = ["low", "medium", "high"];

export async function initBuilder() {
  await agent.on(onMessage);
  await refreshAccount();
  await loadThreads();
  await checkProposal();
  startProposalWatcher();
  builder.ready = true;
}

function startProposalWatcher() {
  if (watcherStarted || typeof window === "undefined") return;
  watcherStarted = true;
  const sync = async () => {
    if (!pack.path || builder.working || deciding || syncingProposal) return;
    syncingProposal = true;
    try {
      const peek = await backend.proposalPeek();
      if ((peek ?? null) !== (pack.proposal?.revision ?? null)) {
        await checkProposal();
      }
    } catch {
      // Ignore transient peek errors; the next poll or focus retries.
    } finally {
      syncingProposal = false;
    }
  };
  setInterval(sync, 4000);
  window.addEventListener("focus", sync);
}

/** Read the sign-in state; load the models the first time it is usable. */
async function refreshAccount() {
  const s = await guard(agent.status);
  if (!s) return;
  builder.auth = s.state;
  builder.email = s.email;
  builder.method = s.method ?? null;
  builder.provider = s.provider ?? null;
  builder.welcomed = s.welcomed;
  builder.signingIn = s.signingIn ? (builder.signingIn ?? "") : null;
  if (s.running && !builder.working) {
    // The window was reloaded during a turn: follow it.
    builder.threadId = s.running.threadId;
    ensureTurn(s.running.turnId);
  }
  if (builder.auth === "signedIn" && !builder.models.length) await loadModels();
}

async function loadModels() {
  try {
    builder.models = await agent.listModels();
    builder.modelError = null;
  } catch (e) {
    builder.models = [];
    builder.modelError = String(e?.message ?? e);
  }
  pickModel();
}

export const retryModels = loadModels;

/** The saved model and effort if they are still offered, else the first model. */
function pickModel() {
  let saved = {};
  try {
    saved = JSON.parse(localStorage.getItem("pip.builder") || "{}");
  } catch {
    saved = {};
  }
  const m = builder.models.find((x) => x.id === saved.model) ?? builder.models[0];
  builder.model = m?.id ?? null;
  builder.effort = EFFORTS.includes(saved.effort) ? saved.effort : "medium";
}

export function remember() {
  localStorage.setItem("pip.builder", JSON.stringify({ model: builder.model, effort: builder.effort }));
}

/** The open pack's conversations. */
async function loadThreads() {
  builder.threads = [];
  if (!pack.path) return;
  builder.threads = (await guard(agent.listThreads)) ?? [];
}

export async function openThread(threadId) {
  if (builder.working) return;
  builder.threadId = threadId;
  builder.turns = [];
  const r = await guard(() => agent.readThread(threadId));
  if (!r || builder.threadId !== threadId) return;
  builder.turns = r.turns ?? [];
  attachProposal();
}

export function newThread() {
  if (builder.working) return;
  builder.threadId = null;
  builder.turns = [];
}

/** Ask the shell whether Builder left an edit waiting; show it in the list and its turn. */
async function checkProposal() {
  if (checkRetryTimer) {
    clearTimeout(checkRetryTimer);
    checkRetryTimer = null;
  }
  const hadProposal = !!pack.proposal;
  try {
    pack.proposal = (await backend.proposalCheck()) ?? null;
    attachProposal();
    if (hadProposal && !pack.proposal) {
      await reloadPack();
    }
  } catch (e) {
    const msg = String(e?.message ?? e);
    if (msg.toLowerCase().includes("in progress")) {
      checkRetryTimer = setTimeout(() => {
        checkRetryTimer = null;
        checkProposal();
      }, 2000);
    } else {
      app.error = msg;
    }
  }
}

function attachProposal() {
  const p = pack.proposal;
  if (!p) {
    for (const t of builder.turns) {
      if (t.approval?.state === "pending") delete t.approval;
    }
    return;
  }
  if (p.threadId !== builder.threadId) return;
  if (builder.turns.some((t) => t.approval?.state === "pending")) {
    for (const t of builder.turns) if (t.approval?.state === "pending") t.approval.proposal = p;
    return;
  }
  const t = builder.turns.findLast((x) => x.status !== "inProgress");
  if (t) t.approval = { itemId: t.items.findLast((i) => i.type === "toolCall" && i.edits)?.id ?? null, proposal: p, state: "pending" };
}

/** "Continue with ChatGPT". `fresh` signs in to another account instead of the last one. */
export async function signIn(fresh = false) {
  builder.signingIn = "";
  const url = await guard(() => agent.login(fresh));
  if (url == null) builder.signingIn = null;
  else if (builder.signingIn != null) builder.signingIn = url;
}

export async function cancelSignIn() {
  builder.signingIn = null;
  await guard(agent.cancelLogin);
}

/** Use an API key for Builder (OpenAI's, or another provider's at `baseUrl`). Resolves to an error message, or null when it was accepted. */
export async function useApiKey(key, baseUrl = "") {
  try {
    await agent.setApiKey(key.trim(), baseUrl);
  } catch (e) {
    return String(e?.message ?? e);
  }
  builder.models = [];
  await refreshAccount();
  return null;
}

export async function removeApiKey() {
  cancelRecording();
  await guard(agent.clearApiKey);
  builder.models = [];
  await refreshAccount();
}

export async function signOut() {
  cancelRecording();
  await guard(agent.logout);
  builder.models = [];
  await refreshAccount();
}

/** The first-sign-in notice was read. */
export async function welcomeSeen() {
  builder.welcomed = true;
  await guard(agent.welcomed);
}

export async function send(text) {
  text = text.trim();
  if (!text || builder.working || builder.auth !== "signedIn") return;
  if (!pack.path) {
    app.error = "Open a pack first. Builder works on the open pack.";
    return;
  }
  const isNew = !builder.threadId;
  builder.working = true;
  pendingUserText = text;
  if (isNew) {
    awaitingNewThread = true;
    earlyEvents = [];
  }
  try {
    const r = await agent.send({ threadId: builder.threadId, text, model: builder.model, effort: builder.effort });
    awaitingNewThread = false;
    if (!builder.threadId) {
      builder.threadId = r.threadId;
      if (!builder.threads.some((t) => t.id === r.threadId)) builder.threads.unshift({ id: r.threadId, preview: text.slice(0, 80), updatedAt: Date.now() / 1000 });
    }
    ensureTurn(r.turnId);
    const buffered = earlyEvents;
    earlyEvents = [];
    for (const ev of buffered) {
      if (!ev.params?.threadId || ev.params.threadId === r.threadId) {
        onMessage(ev);
      }
    }
  } catch (e) {
    awaitingNewThread = false;
    earlyEvents = [];
    app.error = String(e?.message ?? e);
    builder.working = false;
  }
}

export async function stop() {
  await guard(agent.stop);
}

/** The turn a notification is about, created if it arrived before turn/started. */
function ensureTurn(turnId) {
  if (!turnId) turnId = builder.activeTurn ?? builder.turns[builder.turns.length - 1]?.id ?? "unknown";
  let t = builder.turns.find((x) => x.id === turnId);
  if (!t) {
    builder.turns.push({
      id: turnId,
      status: "inProgress",
      startedAt: Date.now(),
      completedAt: null,
      error: null,
      items: pendingUserText ? [{ type: "userMessage", id: `local_${turnId}`, content: [{ type: "text", text: pendingUserText }] }] : [],
    });
    pendingUserText = "";
    t = builder.turns[builder.turns.length - 1];
  }
  if (t.status === "inProgress") {
    builder.activeTurn = turnId;
    builder.working = true;
  }
  return t;
}

const itemIn = (p) => ensureTurn(p.turnId).items.find((i) => i.id === p.itemId);

function onMessage(msg) {
  const p = msg.params ?? {};
  if (msg.method === "account/login/completed") {
    builder.signingIn = null;
    if (p.outcome === "noPlan") app.error = "You signed in, but Pip was not allowed to use your ChatGPT plan. Sign in again and allow it.";
    else if (!p.success && p.error) app.error = `Sign-in failed: ${p.error}`;
    return;
  }
  if (msg.method === "account/updated") {
    refreshAccount();
    return;
  }
  if (awaitingNewThread && !builder.threadId && p.threadId) {
    earlyEvents.push(msg);
    return;
  }
  // Notifications about another conversation are not shown.
  if (p.threadId && p.threadId !== builder.threadId) return;
  switch (msg.method) {
    case "turn/started":
      ensureTurn(p.turn.id);
      break;
    case "item/started": {
      const t = ensureTurn(p.turnId);
      const item = structuredClone(p.item);
      if (item.type === "userMessage") {
        // The shell's copy of what we sent replaces the one shown right away.
        const i = t.items.findIndex((x) => x.type === "userMessage");
        if (i >= 0) {
          t.items[i] = item;
          break;
        }
      }
      if (item.type === "reasoning") item.summary = item.summary?.length ? item.summary : [""];
      if (!t.items.some((x) => x.id === item.id)) t.items.push(item);
      break;
    }
    case "item/agentMessage/delta": {
      const it = itemIn(p);
      if (it) it.text = (it.text ?? "") + p.delta;
      break;
    }
    case "item/reasoning/summaryPartAdded": {
      const it = itemIn(p);
      if (it && p.summaryIndex >= it.summary.length) it.summary.push("");
      break;
    }
    case "item/reasoning/summaryTextDelta": {
      const it = itemIn(p);
      if (!it) break;
      const i = p.summaryIndex ?? it.summary.length - 1;
      while (it.summary.length <= i) it.summary.push("");
      it.summary[i] += p.delta;
      break;
    }
    case "item/completed": {
      const t = ensureTurn(p.turnId);
      const i = t.items.findIndex((x) => x.id === p.item.id);
      if (i >= 0) t.items[i] = { ...t.items[i], ...p.item };
      else t.items.push(structuredClone(p.item));
      break;
    }
    case "error":
      if (!p.willRetry) ensureTurn(p.turnId).error = p.error;
      break;
    case "turn/completed": {
      const t = ensureTurn(p.turn.id);
      t.status = p.turn.status;
      t.completedAt = Date.now();
      // Keep the error's extra fields (manageUsage) from the error notification.
      if (p.turn.error && !t.error) t.error = p.turn.error;
      builder.working = false;
      builder.activeTurn = null;
      const th = builder.threads.find((x) => x.id === builder.threadId);
      if (th) th.updatedAt = Date.now() / 1000;
      checkProposal();
      break;
    }
  }
}

/** Accept or discard Builder's pending change to the list. */
export async function decide(turn, accept) {
  if (!pack.proposal || deciding) return;
  const revision = pack.proposal.revision;
  deciding = true;
  let view;
  let failed = false;
  try {
    view = await (accept ? backend.proposalAccept(revision) : backend.proposalDiscard(revision));
  } catch (e) {
    app.error = String(e?.message ?? e);
    failed = true;
  } finally {
    deciding = false;
  }
  if (failed) {
    await checkProposal();
    return;
  }
  if (view) {
    applyPack(view);
  } else {
    await reloadPack();
  }
  pack.proposal = null;
  for (const t of builder.turns) {
    if (t.approval?.state !== "pending") continue;
    t.approval.state = accept ? "accepted" : "declined";
  }
}

/** Move a corrupt saved proposal aside and refresh the proposal state. */
export async function setAside() {
  if (!pack.proposal || deciding) return;
  const revision = pack.proposal.revision;
  deciding = true;
  await guard(() => backend.proposalSetAside(revision));
  deciding = false;
  await checkProposal();
}

export function findPendingTurn() {
  return builder.turns.findLast((t) => t.approval?.state === "pending");
}
