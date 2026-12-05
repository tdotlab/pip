// Builder runs on Codex through `codex app-server` (JSON-RPC over stdio).
// The Tauri side will own that process and forward its notifications and
// server requests here unchanged. Until then this file plays scripted turns
// using the same method names and item shapes, so the window's reducer is the
// real one.

import { proposalVisuals } from "./mock/proposal.js";

const listeners = new Set();
let account = null; // { type: "chatgpt", email, planType }
let seq = 0;
let running = null; // { turnId, timers, cancelled }
const pendingRequests = new Map();

const id = (p) => `${p}_${(++seq).toString(36)}`;
const emit = (method, params) => listeners.forEach((fn) => fn({ method, params }));
const request = (method, params) => {
  const rid = ++seq;
  return new Promise((resolve) => {
    pendingRequests.set(rid, resolve);
    listeners.forEach((fn) => fn({ id: rid, method, params }));
  });
};

export function on(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export async function readAccount() {
  return { account, requiresOpenaiAuth: true };
}

// account/login/start with type "chatgpt" returns an authUrl the shell opens
// in the browser; account/login/completed arrives when the browser is done.
export async function login() {
  const loginId = id("login");
  setTimeout(() => {
    account = { type: "chatgpt", email: "you@example.com", planType: "plus" };
    emit("account/login/completed", { loginId, success: true });
    emit("account/updated", { authMode: "chatgpt" });
  }, 1600);
  return { type: "chatgpt", loginId, authUrl: "https://auth.openai.com/oauth/authorize?…" };
}

export async function logout() {
  account = null;
  emit("account/updated", { authMode: null });
}

export async function listModels() {
  const efforts = [
    { reasoningEffort: "low", description: "Quick answers, light checking" },
    { reasoningEffort: "medium", description: "Balanced" },
    { reasoningEffort: "high", description: "Reads more pages before it answers" },
    { reasoningEffort: "xhigh", description: "Slowest; for tangled load orders" },
  ];
  return {
    data: [
      { id: "sol", model: "sol", displayName: "Sol", description: "Strongest. Best for planning a whole list.", isDefault: true, defaultReasoningEffort: "medium", supportedReasoningEfforts: efforts },
      { id: "luna", model: "luna", displayName: "Luna", description: "Faster and lighter on your limits.", isDefault: false, defaultReasoningEffort: "medium", supportedReasoningEfforts: efforts },
    ],
  };
}

export async function readRateLimits() {
  return {
    rateLimits: {
      primary: { usedPercent: 34, windowDurationMins: 300, resetsAt: Math.floor(Date.now() / 1000) + 2 * 3600 + 40 * 60 },
      secondary: { usedPercent: 12, windowDurationMins: 10080, resetsAt: Math.floor(Date.now() / 1000) + 4 * 86400 },
    },
  };
}

export async function listThreads() {
  return {
    data: [
      { id: "thr_visuals", preview: "Visuals that won't tank a 1060", updatedAt: Date.now() / 1000 - 600 },
      { id: "thr_crash", preview: "Crash when leaving Doc Mitchell's", updatedAt: Date.now() / 1000 - 86400 * 2 },
      { id: "thr_start", preview: "Start from the Viva New Vegas guide", updatedAt: Date.now() / 1000 - 86400 * 3 },
    ],
  };
}

// The finished turns of a thread, as thread/resume returns them.
export async function readThread(threadId) {
  if (threadId !== "thr_visuals") return { turns: [] };
  return { turns: [visualsTurn()] };
}

export function respond(requestId, result) {
  const done = pendingRequests.get(requestId);
  pendingRequests.delete(requestId);
  done?.(result);
}

export async function interrupt() {
  if (!running) return;
  running.cancelled = true;
  running.timers.forEach(clearTimeout);
  emit("turn/completed", { turn: { id: running.turnId, status: "interrupted" } });
  running = null;
}

export async function startTurn(threadId, text) {
  const turnId = id("turn");
  running = { turnId, timers: [], cancelled: false };
  const script = /problem|check|crash|wrong/i.test(text) ? checkScript() : cannedScript(text);
  emit("turn/started", { threadId, turn: { id: turnId, status: "inProgress" } });
  play(turnId, script);
  return { turn: { id: turnId } };
}

// --- scripted play ---------------------------------------------------------

function play(turnId, steps) {
  let t = 0;
  const run = running;
  for (const step of steps) {
    t += step.after ?? 0;
    run.timers.push(
      setTimeout(() => {
        if (run.cancelled) return;
        step.do(turnId);
      }, t),
    );
  }
  run.timers.push(
    setTimeout(() => {
      if (run.cancelled) return;
      emit("turn/completed", { turn: { id: turnId, status: "completed" } });
      running = null;
    }, t + 200),
  );
}

function reasoning(text, after = 300) {
  const itemId = id("rs");
  const out = [{ after, do: () => emit("item/started", { item: { type: "reasoning", id: itemId, summary: [""] } }) }];
  for (const chunk of text.match(/.{1,14}(\s|$)/g)) {
    out.push({ after: 45, do: () => emit("item/reasoning/summaryTextDelta", { itemId, delta: chunk }) });
  }
  out.push({ after: 120, do: () => emit("item/completed", { item: { type: "reasoning", id: itemId, summary: [text] } }) });
  return out;
}

function command(cmd, output, ms = 700, exitCode = 0) {
  const itemId = id("cmd");
  const item = { type: "commandExecution", id: itemId, command: cmd, cwd: "packs/vnv-utilities", status: "inProgress" };
  return [
    { after: 250, do: () => emit("item/started", { item }) },
    { after: ms, do: () => emit("item/commandExecution/outputDelta", { itemId, delta: output }) },
    { after: 80, do: () => emit("item/completed", { item: { ...item, status: exitCode ? "failed" : "completed", aggregatedOutput: output, exitCode, durationMs: ms } }) },
  ];
}

function message(text) {
  const itemId = id("msg");
  const out = [{ after: 300, do: () => emit("item/started", { item: { type: "agentMessage", id: itemId, text: "" } }) }];
  for (const chunk of text.match(/[\s\S]{1,10}/g)) {
    out.push({ after: 22, do: () => emit("item/agentMessage/delta", { itemId, delta: chunk }) });
  }
  out.push({ after: 60, do: () => emit("item/completed", { item: { type: "agentMessage", id: itemId, text } }) });
  return out;
}

const CHECK_OUT = `Instance PipTest (profile Default), MO2 2.5.2
23 plugins active, 9 official DLC ticked
xNVSE 6.4.9 in the game folder
No missing or out-of-order masters.`;

function checkScript() {
  return [
    ...reasoning("Running Pip's plugin check first, then looking at the two manual steps still open."),
    ...command("pipnv check --json", CHECK_OUT, 900),
    ...command('pipnv recipe check "VNV Utilities.toml"', "Recipe OK: 52 entries, 2 manual steps not marked done.", 400),
    ...message(
      "The plugin check is clean: all 23 plugins have their masters and they load in a valid order.\n\n" +
        "Two manual steps are still open, and both matter:\n\n" +
        "- **UEESM Fixes** has been downloaded but not run. It rebuilds the DLC masters without their known errors.\n" +
        "- **Stewie Tweaks VNV INI** is the guide's settings preset. Until it's installed, Stewie Tweaks runs on its own defaults.\n\n" +
        "Select either one in the list to see the exact steps.",
    ),
  ];
}

function cannedScript(text) {
  return [
    ...reasoning("This is a preview build, so I can only replay a short scripted turn."),
    ...command("pipnv check", CHECK_OUT, 600),
    ...message(
      `Builder isn't connected to Codex yet in this preview, so this answer is canned. You asked:\n\n> ${text.trim().slice(0, 200)}\n\n` +
        "Once it's connected, I'll search Nexus with Pip, read the mod pages and the Viva New Vegas guide, and draft the change here for you to accept or discard.",
    ),
  ];
}

// The finished first turn of the "visuals" thread, including a pending
// proposal: Builder edited the recipe and is waiting for a decision.
function visualsTurn() {
  return {
    id: "turn_v1",
    status: "completed",
    startedAt: Date.now() - 11 * 60 * 1000,
    completedAt: Date.now() - 10 * 60 * 1000 - 18 * 1000,
    items: [
      { type: "userMessage", id: "u1", content: [{ type: "text", text: "Can you add some visual mods? Nothing heavy, I'm on a GTX 1060 and I want it to still feel like New Vegas." }] },
      { type: "reasoning", id: "r1", summary: ["Starting from what the list already has (Interior Lighting Overhaul, Climate Control) and looking for weather and textures that stay close to the vanilla look."] },
      { type: "webSearch", id: "w1", query: "site:vivanewvegas.moddinglinked.com weather visuals" },
      { type: "commandExecution", id: "c1", command: 'pipnv search "nevada skies"', status: "completed", exitCode: 0, durationMs: 1210, aggregatedOutput: "  35998  Nevada Skies - Weather Effects  (114195 endorsements)\n  63748  Enhanced Shaders 'Nevada Skies' ENB Preset (Towdogg's Saturated Edit)  (460 endorsements)\n  48980  Burning Mojave V2 - Now With Nevada Skies Version  (423 endorsements)" },
      { type: "commandExecution", id: "c2", command: "pipnv mod 35998", status: "completed", exitCode: 0, durationMs: 640, aggregatedOutput: "Nevada Skies - Weather Effects vFinal-Rework by Yossarian and Anro24 (nexus 35998)\n\nFiles:\n  #1000077017 Nevada Skies 2281 Rework [MAIN] vFinal-Rework 119.3 MB\n  #1000072637 NV 2281 New Vegas Reloaded [OPTIONAL] vFinal 0.0 MB" },
      { type: "commandExecution", id: "c3", command: 'pipnv search "NMC texture pack"', status: "completed", exitCode: 0, durationMs: 980, aggregatedOutput: "  43135  NMCs_Texture_Pack_For_New_Vegas  (161410 endorsements)\n  90757  NMC's Texture Pack Loading Wheel Standalone  (18 endorsements)" },
      { type: "commandExecution", id: "c4", command: "pipnv mod 43135", status: "completed", exitCode: 0, durationMs: 702, aggregatedOutput: "NMCs_Texture_Pack_For_New_Vegas v1.0 by NeilMc_NMC (nexus 43135)\n\nFiles:\n  #1000055839 NMC New Vegas Patch for ALL Sized packs [UPDATE] v1.1 31.2 MB\n  #1000004090 NMCs Textures NV LARGE Pack Part 1 of 3 FOR NMM  [MAIN] v1.0 1079.8 MB\n  #1000004058 NMCs Textures NV MEDIUM Pack Part 1 of 2 FOR NMM [MAIN] v1.0 1138.2 MB\n  #1000003997 NMCs Textures NV SMALL Pack SINGLE FILE FOR NMM [MAIN] v1.0 858.1 MB\n  …" },
      { type: "fileChange", id: "f1", status: "inProgress", changes: [{ path: "VNV Utilities.toml", kind: { type: "update" } }] },
      { type: "agentMessage", id: "m1", text: "I'd add two mods, both at the end of the list so they win over anything earlier:\n\n- **Nevada Skies** (119 MB) for weather. It's the long-standing weather mod and has settings in MCM, which you already have.\n- **NMC's Texture Pack, small** (858 MB plus its 31 MB patch). The small pack is a single file and is the lightest of the three sizes; the large one is over 3 GB.\n\nI left out ENB presets: they cost the most frames and change the look the most.\n\nThe changes are marked in your list. Nothing is downloaded until you press Install." },
    ],
    approval: { itemId: "f1", proposal: proposalVisuals, state: "pending" },
  };
}
