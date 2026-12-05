// Everything the window asks of Pip goes through here. Today it is a mock
// built from a real test run; later each function becomes a Tauri command
// that calls pip-core (or `pipnv --json`) and returns the same shapes.

import pack from "./mock/pack.json";

const wait = (ms) => new Promise((r) => setTimeout(r, ms));

export async function listPacks() {
  return [
    { id: "vnv-utilities", name: pack.name, mods: pack.mods.length, current: true },
    { id: "lean-vanilla", name: "Lean Vanilla+", mods: 31, current: false },
  ];
}

export async function loadPack() {
  await wait(60);
  return structuredClone(pack);
}

export async function setup() {
  return {
    game: {
      store: "Steam",
      path: "C:\\Games\\Steam\\steamapps\\common\\Fallout New Vegas",
      patched4gb: true,
      xnvse: "6.4.9",
      dlc: 9,
    },
    mo2: {
      instance: "PipTest",
      version: "2.5.2",
      profile: "Default",
      path: "%LOCALAPPDATA%\\ModOrganizer\\PipTest",
      running: false,
      profileSaves: true,
    },
    nexus: { connected: true, via: "MO2", premium: true },
    codex: { version: "0.174.0" },
  };
}

// The load order and its check, as `pipnv check --json` reports them.
export async function plugins() {
  const rows = [
    ["FalloutNV.esm", "Base game", []],
    ["Interior Lighting Overhaul - Core.esm", "Interior Lighting Overhaul", ["FalloutNV.esm"]],
    ["Interior Lighting Overhaul - L38PS.esm", "Interior Lighting Overhaul", ["FalloutNV.esm"]],
    ["DeadMoney.esm", "Base game", ["FalloutNV.esm"]],
    ["HonestHearts.esm", "Base game", ["FalloutNV.esm"]],
    ["OldWorldBlues.esm", "Base game", ["FalloutNV.esm"]],
    ["LonesomeRoad.esm", "Base game", ["FalloutNV.esm"]],
    ["GunRunnersArsenal.esm", "Base game", ["FalloutNV.esm"]],
    ["ClassicPack.esm", "Base game", ["FalloutNV.esm"]],
    ["MercenaryPack.esm", "Base game", ["FalloutNV.esm"]],
    ["TribalPack.esm", "Base game", ["FalloutNV.esm"]],
    ["CaravanPack.esm", "Base game", ["FalloutNV.esm"]],
    ["Strip Lights Region Fix.esm", "Strip Lights Region Fix", ["FalloutNV.esm"]],
    ["fixy crap ue.esp", "Skinned Mesh Improvement Mod", ["FalloutNV.esm"]],
    ["d20Fixes.esm", "Supplementary Fixes and Tweaks", ["FalloutNV.esm", "DeadMoney.esm", "HonestHearts.esm", "OldWorldBlues.esm", "LonesomeRoad.esm", "GunRunnersArsenal.esm"]],
    ["Unofficial Patch NVSE Plus.esp", "Unofficial Patch NVSE Plus", ["FalloutNV.esm"]],
    ["NVMIM.esp", "NVMIM", ["FalloutNV.esm"]],
    ["YUP - Base Game + All DLC.esm", "YUP", ["FalloutNV.esm", "DeadMoney.esm", "HonestHearts.esm", "OldWorldBlues.esm", "LonesomeRoad.esm", "GunRunnersArsenal.esm"]],
    ["NVMIM - YUP Patch.esp", "NVMIM YUP Patch", ["FalloutNV.esm", "NVMIM.esp", "YUP - Base Game + All DLC.esm"]],
    ["JustAssortedMods.esp", "JAM - Just Assorted Mods", ["FalloutNV.esm"]],
    ["The Mod Configuration Menu.esp", "The Mod Configuration Menu", ["FalloutNV.esm"]],
    ["Interior Lighting Overhaul - Ultimate Edition.esp", "Interior Lighting Overhaul", ["FalloutNV.esm", "Interior Lighting Overhaul - Core.esm", "Interior Lighting Overhaul - L38PS.esm"]],
    ["WMIMNV.esp", "Weapon Mesh Improvement Mod", ["FalloutNV.esm"]],
  ];
  return {
    checkedAt: Date.now() - 2 * 60 * 1000,
    problems: [],
    plugins: rows.map(([name, mod, masters], i) => ({
      index: i,
      name,
      mod,
      masters,
      active: true,
      kind: name.endsWith(".esm") ? "master" : "plugin",
    })),
  };
}
