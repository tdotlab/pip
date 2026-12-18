// Everything the window asks of Pip goes through here. Inside the app each
// function is a Tauri command over pip-core (app/src-tauri/src/pack.rs). In a
// plain browser (`npm run dev`) the same functions return mock data in the
// same shapes, built from a real test run.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import mockPack from "./mock/pack.json";
import mockPlugins from "./mock/plugins.json";
import { proposalVisuals } from "./mock/proposal.js";

export const inApp = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

const wait = (ms) => new Promise((r) => setTimeout(r, ms));
let mock = structuredClone(mockPack);

export async function listPacks() {
  if (inApp) return invoke("packs");
  return [
    { path: "C:\\Packs\\VNV Utilities.toml", name: mock.name, mods: mock.mods.length, current: true, installed: true, error: null },
    { path: "C:\\Packs\\Lean Vanilla+.toml", name: "Lean Vanilla+", mods: 31, current: false, installed: false, error: null },
  ];
}

/** The open pack, or null when none is open yet. */
export async function loadPack() {
  if (inApp) return invoke("load_pack");
  await wait(60);
  return structuredClone(mock);
}

export async function selectPack(path) {
  if (inApp) return invoke("select_pack", { path });
  return structuredClone(mock);
}

/** Pick a recipe with the system file dialog. Null when cancelled. */
export async function openRecipe() {
  if (inApp) return invoke("open_recipe");
  return null;
}

export async function newPack(starter = false) {
  if (inApp) return invoke("new_pack", { starter });
  if (starter) return { ...structuredClone(mock), name: "VNV Utilities", path: "C:\\Packs\\VNV Utilities.toml" };
  return { name: "New pack", description: null, path: "C:\\Packs\\New pack.toml", planned: false, installedPack: null, mods: [] };
}

/** { setup: { game, mo2 } | null, instances: [[name, folder]], error } */
export async function setup() {
  if (inApp) return invoke("setup");
  return {
    setup: {
      game: {
        path: "C:\\Games\\Steam\\steamapps\\common\\Fallout New Vegas",
        store: "Steam",
        patched4gb: true,
        xnvse: "6.4.9",
        dlc: 9,
        dlcTotal: 9,
      },
      mo2: {
        instance: "PipTest",
        path: "C:\\Users\\you\\AppData\\Local\\ModOrganizer\\PipTest",
        version: "2.5.2",
        profile: "Default",
        profiles: ["Default"],
        running: false,
        profileSaves: true,
        exe: "C:\\Modding\\MO2\\ModOrganizer.exe",
      },
    },
    instances: [["PipTest", "C:\\Users\\you\\AppData\\Local\\ModOrganizer\\PipTest"]],
    error: null,
  };
}

export async function chooseInstance(instance) {
  if (inApp) return invoke("choose_instance", { instance });
  return setup();
}

/** { connected, via: "MO2" | "file" | "env", name, premium, error }. Asks Nexus. */
export async function nexus() {
  if (inApp) return invoke("nexus");
  return { connected: true, via: "MO2", name: "you", premium: true, error: null };
}

/** The load order and its check: { profile, plugins: [{ name, from, masters, active, master }], problems, fixable, warnings }. */
export async function plugins() {
  if (inApp) return invoke("plugins");
  await wait(300);
  return structuredClone(mockPlugins);
}

/** Write the load order again (masters first). Resolves like `plugins`. */
export async function fixLoadOrder() {
  if (inApp) return invoke("fix_load_order");
  await wait(300);
  return { ...structuredClone(mockPlugins), problems: [], fixable: false };
}

export async function setEnabled(name, enabled) {
  if (inApp) return invoke("set_enabled", { name, enabled });
  const m = mock.mods.find((x) => x.name === name);
  m.enabled = enabled;
  m.changed = m.target === "data";
  mock.planned = false;
  if (m.target === "manual") m.status = enabled ? "todo" : "disabled";
  else if (!enabled) m.status = "disabled";
  else if (m.status === "disabled") m.status = "installed";
  return structuredClone(mock);
}

export async function markStep(name, done) {
  if (inApp) return invoke("mark_step", { name, done });
  mock.mods.find((x) => x.name === name).status = done ? "done" : "todo";
  return structuredClone(mock);
}

/**
 * Plan if the recipe changed, then download and install. `onProgress` gets
 * { phase: "plan" | "download" | "install", current, done, total }.
 * Resolves to { report, pack }.
 */
export async function install(onProgress, approval = null) {
  if (inApp) {
    const stop = await listen("install-progress", (e) => onProgress(e.payload));
    try {
      return await invoke("install", { approval });
    } finally {
      stop();
    }
  }
  const list = mock.mods.filter((m) => m.enabled && (m.status === "new" || m.status === "update"));
  const total = list.reduce((n, m) => n + m.files.reduce((s, f) => s + (f.size || 0), 0), 0);
  let done = 0;
  for (const m of list) {
    const size = m.files.reduce((s, f) => s + (f.size || 0), 0);
    for (let i = 0; i < 24; i++) {
      await wait(70);
      done += size / 24;
      onProgress({ phase: "download", current: m.name, done, total });
    }
    onProgress({ phase: "install", current: m.name, done, total });
    m.status = "installed";
    m.changed = false;
    m.files.forEach((f) => (f.downloaded = true));
  }
  mock.planned = true;
  for (const m of mock.mods) m.changed = false;
  return { report: { installed: list.map((m) => m.name) }, pack: structuredClone(mock) };
}

/** Start New Vegas through Mod Organizer 2. */
export async function play() {
  if (inApp) return invoke("play");
}

/** Read-only inspection of any interrupted install journal, or null. */
export async function pendingRecovery() {
  if (inApp) return invoke("pending_recovery");
  return null;
}

/** Explicitly recover an interrupted game-root journal after user confirmation. */
export async function recoverPending(confirm, identity) {
  if (inApp) return invoke("recover_pending", { confirm: Boolean(confirm), identity });
  return null;
}

export async function openFolder(which) {
  if (inApp && which) return invoke("open_folder", { which });
}

/** Open an https page (ChatGPT usage settings, a mod page) in the default browser. */
export async function openUrl(url) {
  if (inApp) return invoke("open_url", { url });
  window.open(url, "_blank", "noreferrer");
}

// --- Builder's edits ---------------------------------------------------------
// Builder changes the list by editing the recipe. The shell keeps the recipe
// as it was before the turn (builder_send takes the copy), and afterwards
// reports the difference as a proposal:
// { id, revision, threadId, packChanges, adds: [{ after, mod }], removes, changes: [{ name, what }], canAccept, corrupt, error }.

let mockProposal = {
  id: "prop_mock",
  revision: "prop_mock:mock",
  threadId: "thr_visuals",
  packChanges: [],
  removedMods: [],
  ...proposalVisuals,
  canAccept: true,
  corrupt: false,
  error: null,
};

/** After a Builder turn: what it changed, or null. */
export async function proposalCheck() {
  if (inApp) return invoke("proposal_check");
  return structuredClone(mockProposal);
}

/** Current snapshot revision if one exists, or null. */
export async function proposalPeek() {
  if (inApp) return invoke("proposal_peek");
  return mockProposal?.revision ?? null;
}

/** Keep Builder's edit. Resolves to the pack as it now is. */
export async function proposalAccept(revision) {
  if (inApp) return invoke("proposal_accept", { revision });
  if (mockProposal) {
    for (const a of mockProposal.adds) {
      const at = a.after == null ? -1 : mock.mods.findIndex((m) => m.name === a.after);
      mock.mods.splice(at + 1, 0, structuredClone(a.mod));
    }
    mock.mods = mock.mods.filter((m) => !mockProposal.removes.includes(m.name));
  }
  mockProposal = null;
  return structuredClone(mock);
}

/** Put the recipe back as it was before Builder's turn. */
export async function proposalDiscard(revision) {
  if (inApp) return invoke("proposal_discard", { revision });
  mockProposal = null;
  return structuredClone(mock);
}

/** Move a corrupt saved proposal aside. */
export async function proposalSetAside(revision) {
  if (inApp) return invoke("proposal_set_aside", { revision });
  mockProposal = null;
}
