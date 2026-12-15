// Builder in a plain browser (`npm run dev`): scripted turns with the same
// commands, notifications and item shapes as the real back end
// (app/src-tauri/src/builder), so the window's reducer is the real one.
// agent.js picks this or the app.

const listeners = new Set();
// The preview starts signed in; App.svelte's #signed-out and #welcome show the other states.
let account = { state: "signedIn", method: "chatgpt", credentialId: "mock:chatgpt", email: "you@example.com", name: "You", welcomed: true };
let seq = 0;
let running = null; // { threadId, turnId, timers, cancelled }

const id = (p) => `${p}_${(++seq).toString(36)}`;
const now = () => Math.floor(Date.now() / 1000);
const emit = (method, params) => listeners.forEach((fn) => fn({ method, params }));

export async function on(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export async function status() {
  return { ...account, signingIn: false, running: null };
}

/** Preview helper: put the account in another state. */
export function setPreview(patch) {
  account = { ...account, ...patch };
}

let loginTimer = null;

export async function login() {
  if (loginTimer) clearTimeout(loginTimer);
  loginTimer = setTimeout(() => {
    loginTimer = null;
    account = { state: "signedIn", method: "chatgpt", credentialId: id("cred"), email: "you@example.com", name: "You", welcomed: false };
    emit("account/login/completed", { success: true, outcome: "signedIn", error: null });
    emit("account/updated", {});
  }, 1600);
  return "https://auth.openai.com/api/accounts/authorize";
}

export async function cancelLogin() {
  if (loginTimer) {
    clearTimeout(loginTimer);
    loginTimer = null;
    emit("account/login/completed", { success: false, outcome: "cancelled", error: null });
    emit("account/updated", {});
  }
}

export async function logout() {
  account = { state: "signedOut", credentialId: null, email: null, name: null, welcomed: account.welcomed };
  emit("account/updated", {});
  return true;
}

export async function setApiKey(key, baseUrl = "") {
  if (baseUrl ? key.length < 8 : !/^sk-[A-Za-z0-9_-]{16,}$/.test(key)) throw new Error("That doesn't look like an API key.");
  const provider = baseUrl ? new URL(baseUrl).host : null;
  account = { state: "signedIn", method: "apiKey", provider, credentialId: id("cred"), email: null, name: null, welcomed: true };
  emit("account/updated", {});
}

export async function clearApiKey() {
  account = { state: "signedOut", method: null, credentialId: null, email: null, name: null, welcomed: account.welcomed };
  emit("account/updated", {});
}

export async function welcomed() {
  account.welcomed = true;
}

export async function listModels() {
  return [
    { id: "sol", name: "Sol" },
    { id: "luna", name: "Luna" },
  ];
}

const threads = [
  { id: "thr_visuals", preview: "Visuals that won't tank a 1060", updatedAt: now() - 600 },
  { id: "thr_crash", preview: "Crash when leaving Doc Mitchell's", updatedAt: now() - 86400 * 2 },
  { id: "thr_start", preview: "Start from the Viva New Vegas guide", updatedAt: now() - 86400 * 3 },
];

export async function listThreads() {
  return threads;
}

export async function readThread(threadId) {
  const t = threads.find((x) => x.id === threadId);
  return { ...t, turns: threadId === "thr_visuals" ? [visualsTurn()] : [] };
}

export async function stop() {
  if (!running) return;
  const { threadId, turnId } = running;
  running.cancelled = true;
  running.timers.forEach(clearTimeout);
  emit("turn/completed", { threadId, turnId, turn: { id: turnId, status: "interrupted", error: null } });
  running = null;
}

export async function send({ threadId, text }) {
  if (!threadId) {
    threadId = id("thr");
    threads.unshift({ id: threadId, preview: text.slice(0, 80), updatedAt: now() });
  }
  const turnId = id("turn");
  running = { threadId, turnId, timers: [], cancelled: false };
  const limit = /limit/i.test(text);
  const script = [
    { after: 0, do: () => emit("item/started", { threadId, turnId, item: { type: "userMessage", id: `user_${turnId}`, content: [{ type: "text", text }] } }) },
    ...(limit ? [] : /problem|check|crash|wrong/i.test(text) ? checkScript() : cannedScript(text)),
  ];
  setTimeout(() => emit("turn/started", { threadId, turn: { id: turnId, status: "inProgress" } }));
  play(threadId, turnId, script, limit);
  return { threadId, turnId };
}

// --- scripted play ---------------------------------------------------------

function play(threadId, turnId, steps, limit) {
  let t = 10;
  const run = running;
  for (const step of steps) {
    t += step.after ?? 0;
    run.timers.push(
      setTimeout(() => {
        if (!run.cancelled) step.do(threadId, turnId);
      }, t),
    );
  }
  run.timers.push(
    setTimeout(() => {
      if (run.cancelled) return;
      if (limit) {
        // What the shell sends for subscription_sharing_usage_limit_exceeded.
        const message = "You've reached the usage limit for Pip on your ChatGPT plan. Manage usage in ChatGPT settings.";
        emit("error", { threadId, turnId, error: { message, manageUsage: true }, willRetry: false });
        emit("turn/completed", { threadId, turnId, turn: { id: turnId, status: "failed", error: { message, manageUsage: true } } });
      } else {
        emit("turn/completed", { threadId, turnId, turn: { id: turnId, status: "completed", error: null } });
      }
      running = null;
    }, t + 400),
  );
}

function reasoning(text, after = 300) {
  const itemId = id("rs");
  const out = [{ after, do: (threadId, turnId) => emit("item/started", { threadId, turnId, item: { type: "reasoning", id: itemId, summary: [] } }) }];
  out.push({ after: 10, do: (threadId, turnId) => emit("item/reasoning/summaryPartAdded", { threadId, turnId, itemId, summaryIndex: 0 }) });
  for (const chunk of text.match(/.{1,14}(\s|$)/g)) {
    out.push({ after: 45, do: (threadId, turnId) => emit("item/reasoning/summaryTextDelta", { threadId, turnId, itemId, delta: chunk, summaryIndex: 0 }) });
  }
  out.push({ after: 120, do: (threadId, turnId) => emit("item/completed", { threadId, turnId, item: { type: "reasoning", id: itemId, summary: [text] } }) });
  return out;
}

function tool(name, args, label, output, ms = 700, ok = true) {
  const itemId = id("fc");
  const edits = name === "edit_recipe" || name === "write_recipe";
  const item = { type: "toolCall", id: itemId, tool: name, label: "", arguments: JSON.stringify(args), status: "inProgress", edits };
  return [
    { after: 250, do: (threadId, turnId) => emit("item/started", { threadId, turnId, item }) },
    {
      after: ms,
      do: (threadId, turnId) =>
        emit("item/completed", { threadId, turnId, item: { type: "toolCall", id: itemId, tool: name, label, status: ok ? "completed" : "failed", output, edits: edits && ok } }),
    },
  ];
}

function message(text) {
  const itemId = id("msg");
  const out = [{ after: 300, do: (threadId, turnId) => emit("item/started", { threadId, turnId, item: { type: "agentMessage", id: itemId, text: "" } }) }];
  for (const chunk of text.match(/[\s\S]{1,10}/g)) {
    out.push({ after: 22, do: (threadId, turnId) => emit("item/agentMessage/delta", { threadId, turnId, itemId, delta: chunk }) });
  }
  out.push({ after: 60, do: (threadId, turnId) => emit("item/completed", { threadId, turnId, item: { type: "agentMessage", id: itemId, text } }) });
  return out;
}

// pip-core's health report, as check_setup returns it.
const CHECK_OUT = JSON.stringify({ profile: "Default", plugins: 23, problems: [], warnings: [], xnvse: "6.4.9" });

function checkScript() {
  return [
    ...reasoning("Running Pip's setup check first, then looking at the two manual steps still open."),
    ...tool("check_setup", {}, "Checked the MO2 setup", CHECK_OUT, 900),
    ...tool("read_recipe", {}, "Read the recipe", "[pack]\nname = \"VNV Utilities\"\n…", 300),
    ...message(
      "The setup check is clean: all 23 plugins have their masters and they load in a valid order.\n\n" +
        "Two manual steps are still open, and both matter:\n\n" +
        "- **UEESM Fixes** has been downloaded but not run. It rebuilds the DLC masters without their known errors.\n" +
        "- **Stewie Tweaks VNV INI** is the guide's settings preset. Until it's installed, Stewie Tweaks runs on its own defaults.\n\n" +
        "Select either one in the list to see the exact steps.",
    ),
  ];
}

function cannedScript(text) {
  return [
    ...reasoning("This is the browser preview, so I can only replay a short scripted turn."),
    ...tool("check_setup", {}, "Checked the MO2 setup", CHECK_OUT, 600),
    ...message(
      `This is the browser preview of Pip, so this answer is canned. You asked:\n\n> ${text.trim().slice(0, 200)}\n\n` +
        "In the app, Builder searches Nexus, reads the mod pages and the Viva New Vegas guide, and edits the recipe for you to accept or discard.",
    ),
  ];
}

// The finished first turn of the "visuals" thread. Its edit to the recipe is
// still waiting for a decision; the mock backend's proposalCheck reports it.
function visualsTurn() {
  const end = Date.now() - (10 * 60 + 18) * 1000;
  const searchHits = (hits) => JSON.stringify(hits.map(([mod_id, name, endorsements]) => ({ mod_id, name, endorsements })));
  return {
    id: "turn_v1",
    status: "completed",
    error: null,
    startedAt: Date.now() - 11 * 60 * 1000,
    completedAt: end,
    items: [
      { type: "userMessage", id: "u1", content: [{ type: "text", text: "Can you add some visual mods? Nothing heavy, I'm on a GTX 1060 and I want it to still feel like New Vegas." }] },
      { type: "reasoning", id: "r1", summary: ["Starting from what the list already has (Interior Lighting Overhaul, Climate Control) and looking for weather and textures that stay close to the vanilla look."] },
      { type: "webSearch", id: "w1", query: "site:vivanewvegas.moddinglinked.com weather visuals", status: "completed" },
      { type: "toolCall", id: "c1", tool: "search_nexus", status: "completed", edits: false, label: 'Searched Nexus for "nevada skies" (3 found)', output: searchHits([[35998, "Nevada Skies - Weather Effects", 114195], [63748, "Enhanced Shaders 'Nevada Skies' ENB Preset", 460], [48980, "Burning Mojave V2 - Now With Nevada Skies Version", 423]]) },
      { type: "toolCall", id: "c2", tool: "mod_info", status: "completed", edits: false, label: "Looked up Nevada Skies - Weather Effects (35998)", output: '{"mod":{"name":"Nevada Skies - Weather Effects","author":"Yossarian and Anro24","version":"vFinal-Rework"},"files":[{"file_id":1000077017,"name":"Nevada Skies 2281 Rework","category":"MAIN","primary":true}]}' },
      { type: "toolCall", id: "c3", tool: "search_nexus", status: "completed", edits: false, label: 'Searched Nexus for "NMC texture pack" (2 found)', output: searchHits([[43135, "NMCs_Texture_Pack_For_New_Vegas", 161410], [90757, "NMC's Texture Pack Loading Wheel Standalone", 18]]) },
      { type: "toolCall", id: "c4", tool: "mod_info", status: "completed", edits: false, label: "Looked up NMCs_Texture_Pack_For_New_Vegas (43135)", output: '{"mod":{"name":"NMCs_Texture_Pack_For_New_Vegas","author":"NeilMc_NMC","version":"1.0"},"files":[{"name":"NMCs Textures NV SMALL Pack SINGLE FILE FOR NMM","category":"MAIN"},{"name":"NMC New Vegas Patch for ALL Sized packs","category":"UPDATE"}]}' },
      { type: "toolCall", id: "f1", tool: "edit_recipe", status: "completed", edits: true, label: "Edited the recipe", output: "Saved. The recipe now has 54 mods." },
      { type: "agentMessage", id: "m1", text: "I'd add two mods, both at the end of the list so they win over anything earlier:\n\n- **Nevada Skies** (119 MB) for weather. It's the long-standing weather mod and has settings in MCM, which you already have.\n- **NMC's Texture Pack, small** (858 MB plus its 31 MB patch). The small pack is a single file and is the lightest of the three sizes; the large one is over 3 GB.\n\nI left out ENB presets: they cost the most frames and change the look the most.\n\nThe changes are marked in your list. Nothing is downloaded until you press Install." },
    ],
  };
}
