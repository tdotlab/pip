// The window's state: the open pack, and Builder's conversation. Builder's
// part is a reducer over app-server notifications, so it stays the same when
// the mock in codex.js is replaced by the real process.

import * as backend from "./backend.js";
import * as codex from "./codex.js";

export const app = $state({
  tab: "mods",
  builderOpen: true,
  setup: null, // { game, mo2 } or null when no instance was found
  setupError: null,
  instances: [], // [name, folder] of MO2's global instances
  nexus: null, // { connected, via, name, premium, error }
  packs: [],
  error: null, // the last thing that failed, shown until dismissed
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
  connected: false, // codex app-server is running and answered
  codexVersion: null, // null when Codex is not installed
  pipnv: true, // Builder can run Pip's command line
  error: null, // why Codex could not start, or stopped
  account: null,
  signingIn: null, // the loginId while the browser sign-in is open
  models: [],
  model: null,
  effort: null,
  limits: null,
  threads: [],
  threadId: null,
  turns: [],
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
  await guard(async () => {
    const [p, s, packs] = await Promise.all([backend.loadPack(), backend.setup(), backend.listPacks()]);
    if (p) applyPack(p);
    else pack.loaded = true;
    applySetup(s);
    app.packs = packs;
  });
  refreshNexus();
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
  await reloadPack();
}

export async function reloadPack() {
  const p = await guard(backend.loadPack);
  if (p) applyPack(p);
}

async function switchTo(get) {
  const view = await guard(get);
  if (!view) return;
  applyPack(view);
  app.packs = (await guard(backend.listPacks)) ?? app.packs;
  // Builder's conversations and any edit it left belong to the pack.
  newThread();
  await loadThreads();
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
  }
  refreshSetup();
}

export async function play() {
  await guard(backend.play);
}

export async function openFolder(which) {
  const f = await guard(backend.folders);
  if (f?.[which]) await guard(() => backend.openPath(f[which]));
}

// --- Builder ---------------------------------------------------------------
// Builder is a Codex conversation started in the pack's folder. It changes
// the list by editing the recipe; after each turn the shell diffs the recipe
// against its state before the turn and the change shows as a proposal.

let context = null; // { cwd, instructions } for the open pack
let pendingUserText = "";
let deciding = false;

const ms = (s) => (s == null ? null : s * 1000);

export async function initBuilder() {
  codex.on(onMessage);
  const info = await guard(codex.connect);
  builder.codexVersion = info?.version ?? null;
  builder.pipnv = info?.pipnv ?? false;
  builder.error = info?.error ?? null;
  builder.connected = !!info?.version && !info.error;
  if (builder.connected) {
    await guard(async () => {
      const [acct, models] = await Promise.all([codex.readAccount(), codex.listModels()]);
      builder.account = acct.account;
      builder.models = models.data;
      pickModel();
    });
    refreshLimits();
    await loadThreads();
    await checkProposal();
  }
  builder.ready = true;
}

/** The saved model and effort if Codex still offers them, else its defaults. */
function pickModel() {
  const saved = JSON.parse(localStorage.getItem("pip.builder") || "{}");
  const m = builder.models.find((x) => x.id === saved.model) ?? builder.models.find((x) => x.isDefault) ?? builder.models[0];
  builder.model = m?.id ?? null;
  const efforts = (m?.supportedReasoningEfforts ?? []).map((e) => e.reasoningEffort);
  builder.effort = efforts.includes(saved.effort) ? saved.effort : (m?.defaultReasoningEffort ?? null);
}

export function remember() {
  const m = builder.models.find((x) => x.id === builder.model);
  const efforts = (m?.supportedReasoningEfforts ?? []).map((e) => e.reasoningEffort);
  if (m && !efforts.includes(builder.effort)) builder.effort = m.defaultReasoningEffort;
  localStorage.setItem("pip.builder", JSON.stringify({ model: builder.model, effort: builder.effort }));
}

async function refreshLimits() {
  if (!builder.account) return;
  try {
    builder.limits = (await codex.readRateLimits()).rateLimits;
  } catch {
    builder.limits = null;
  }
}

/** The open pack's folder and Builder's instructions, then its conversations. */
async function loadThreads() {
  context = null;
  builder.threads = [];
  if (!builder.connected || !pack.path) return;
  try {
    context = await backend.codexContext();
    builder.threads = (await codex.listThreads(context.cwd)).data;
  } catch (e) {
    app.error = String(e?.message ?? e);
  }
}

/** Server turns carry seconds; the window keeps milliseconds. */
function fromServer(turn) {
  return { ...turn, startedAt: ms(turn.startedAt), completedAt: ms(turn.completedAt) };
}

export async function openThread(threadId) {
  if (builder.working || !context) return;
  builder.threadId = threadId;
  builder.turns = [];
  const r = await guard(() => codex.resumeThread(threadId, { ...context, model: builder.model }));
  if (!r || builder.threadId !== threadId) return;
  builder.turns = (r.thread.turns ?? []).map(fromServer);
  attachProposal();
}

export function newThread() {
  if (builder.working) return;
  builder.threadId = null;
  builder.turns = [];
}

/** Ask the shell whether Builder left an edit waiting; show it in the list and its turn. */
async function checkProposal() {
  pack.proposal = (await guard(backend.proposalCheck)) ?? null;
  attachProposal();
}

function attachProposal() {
  const p = pack.proposal;
  if (!p || p.threadId !== builder.threadId) return;
  if (builder.turns.some((t) => t.approval?.state === "pending")) {
    for (const t of builder.turns) if (t.approval?.state === "pending") t.approval.proposal = p;
    return;
  }
  const t = builder.turns.findLast((x) => x.status !== "inProgress");
  if (t) t.approval = { itemId: t.items.findLast((i) => i.type === "fileChange")?.id ?? null, proposal: p, state: "pending" };
}

export async function signIn() {
  const r = await guard(codex.login);
  if (!r?.authUrl) return;
  builder.signingIn = r.loginId;
  await guard(() => backend.openUrl(r.authUrl));
}

export async function cancelSignIn() {
  const loginId = builder.signingIn;
  builder.signingIn = null;
  if (loginId && codex.cancelLogin) await guard(() => codex.cancelLogin(loginId));
}

export async function signOut() {
  await guard(codex.logout);
  builder.account = null;
  builder.limits = null;
}

export async function send(text) {
  text = text.trim();
  if (!text || builder.working || !builder.connected) return;
  if (!context) await loadThreads();
  if (!context) {
    app.error = "Open a pack first. Builder works on the open pack.";
    return;
  }
  builder.working = true;
  try {
    if (!builder.threadId) {
      const r = await codex.startThread({ ...context, model: builder.model });
      builder.threadId = r.thread.id;
      builder.threads.unshift({ ...r.thread, preview: text.slice(0, 80) });
    }
    await backend.proposalBegin(builder.threadId);
    pendingUserText = text;
    const r = await codex.startTurn(builder.threadId, text, { model: builder.model, effort: builder.effort });
    ensureTurn(r.turn.id);
  } catch (e) {
    app.error = String(e?.message ?? e);
    builder.working = false;
  }
}

export async function stop() {
  const t = builder.activeTurn;
  if (t && builder.threadId) await guard(() => codex.interrupt(builder.threadId, t));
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
      items: [{ type: "userMessage", id: `local_${turnId}`, content: [{ type: "text", text: pendingUserText }] }],
    });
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
  // Notifications about another conversation (or none) are not shown.
  if (p.threadId && p.threadId !== builder.threadId) return;
  switch (msg.method) {
    case "turn/started":
      ensureTurn(p.turn.id);
      break;
    case "item/started": {
      const t = ensureTurn(p.turnId);
      const item = structuredClone(p.item);
      if (item.type === "userMessage") {
        // The server's copy of what we sent replaces the one shown right away.
        const i = t.items.findIndex((x) => x.id === `local_${t.id}`);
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
    case "item/commandExecution/outputDelta": {
      const it = itemIn(p);
      if (it) it.aggregatedOutput = (it.aggregatedOutput || "") + p.delta;
      break;
    }
    case "item/completed": {
      const t = ensureTurn(p.turnId);
      const i = t.items.findIndex((x) => x.id === p.item.id);
      if (i >= 0) t.items[i] = { ...t.items[i], ...p.item };
      else if (p.item.type !== "userMessage" || !t.items.some((x) => x.type === "userMessage")) t.items.push(structuredClone(p.item));
      break;
    }
    case "error":
      if (!p.willRetry) ensureTurn(p.turnId).error = p.error;
      break;
    case "turn/completed": {
      const t = ensureTurn(p.turn.id);
      t.status = p.turn.status;
      t.completedAt = Date.now();
      if (p.turn.error) t.error = p.turn.error;
      builder.working = false;
      builder.activeTurn = null;
      const th = builder.threads.find((x) => x.id === builder.threadId);
      if (th) th.updatedAt = Date.now() / 1000;
      checkProposal();
      refreshLimits();
      break;
    }
    case "account/login/completed":
      builder.signingIn = null;
      if (!p.success && p.error) app.error = `Sign-in failed: ${p.error}`;
      break;
    case "account/updated":
      guard(async () => {
        builder.account = (await codex.readAccount()).account;
        if (builder.account && !builder.models.length) {
          builder.models = (await codex.listModels()).data;
          pickModel();
        }
        refreshLimits();
      });
      break;
    case "account/rateLimits/updated":
      builder.limits = p.rateLimits;
      break;
    case "pip/codexExited": {
      const t = builder.turns.find((x) => x.id === builder.activeTurn);
      if (t) t.status = "interrupted";
      builder.working = false;
      builder.activeTurn = null;
      builder.connected = false;
      builder.error = "Codex stopped. Restart Pip to use Builder again.";
      break;
    }
  }
}

/** Accept or discard Builder's pending change to the list. */
export async function decide(turn, accept) {
  if (!pack.proposal || deciding) return;
  deciding = true;
  const view = await guard(accept ? backend.proposalAccept : backend.proposalDiscard);
  deciding = false;
  if (!view) return;
  applyPack(view);
  pack.proposal = null;
  for (const t of builder.turns) {
    if (t.approval?.state !== "pending") continue;
    t.approval.state = accept ? "accepted" : "declined";
    const fc = t.items.find((i) => i.id === t.approval.itemId);
    if (fc) fc.status = accept ? "completed" : "declined";
  }
}

export function findPendingTurn() {
  return builder.turns.findLast((t) => t.approval?.state === "pending");
}

