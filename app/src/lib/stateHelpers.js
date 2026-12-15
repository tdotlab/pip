// Pure state transition helpers shared by state.svelte.js and unit tests.

export function accountKey(s) {
  return `${s?.auth ?? s?.state ?? ""}|${s?.method ?? ""}|${s?.provider ?? ""}|${s?.credentialId ?? ""}|${s?.email ?? ""}`;
}

export function shouldClearAndReloadModels(prevKey, nextState, currentModelCount) {
  if (nextState.state !== "signedIn") {
    return { clear: currentModelCount > 0, reload: false };
  }
  const changed = prevKey !== accountKey(nextState);
  if (changed) {
    return { clear: true, reload: true };
  }
  return { clear: false, reload: currentModelCount === 0 };
}

export function createAccountSync({ builder, getStatus, listModels, pickModel, onRunning }) {
  let accountSeq = 0;
  let modelsSeq = 0;

  async function loadModels(expectedAccountSeq = accountSeq) {
    const seq = ++modelsSeq;
    try {
      const models = await listModels();
      if (seq !== modelsSeq || expectedAccountSeq !== accountSeq || builder.auth !== "signedIn") return;
      builder.models = models;
      builder.modelError = null;
    } catch (e) {
      if (seq !== modelsSeq || expectedAccountSeq !== accountSeq || builder.auth !== "signedIn") return;
      builder.models = [];
      builder.modelError = String(e?.message ?? e);
    }
    pickModel();
  }

  async function refreshAccount() {
    const seq = ++accountSeq;
    const s = await getStatus();
    if (!s || seq !== accountSeq) return;
    const prevKey = accountKey(builder);
    const { clear, reload } = shouldClearAndReloadModels(prevKey, s, builder.models.length);
    builder.auth = s.state;
    builder.email = s.email;
    builder.method = s.method ?? null;
    builder.provider = s.provider ?? null;
    builder.credentialId = s.credentialId ?? null;
    builder.welcomed = s.welcomed;
    builder.signingIn = s.signingIn ? (builder.signingIn ?? "") : null;
    if (s.running && !builder.working) {
      onRunning?.(s.running);
    }
    if (clear) {
      modelsSeq += 1;
      builder.models = [];
      builder.model = null;
      builder.modelError = null;
    }
    if (reload) await loadModels(seq);
  }

  return { refreshAccount, loadModels: () => loadModels(accountSeq) };
}

export function buildListRows(mods, prop) {
  const rows = mods.map((m) => ({ mod: m, change: null }));
  if (!prop) return rows;
  const removedByName = new Map((prop.removedMods ?? []).map((r) => [r.mod.name, r]));
  const lastRemovedForAnchor = new Map();
  for (const name of prop.removes ?? []) {
    const existing = rows.find((x) => x.mod.name === name);
    if (existing) {
      existing.change = "remove";
      continue;
    }
    const info = removedByName.get(name);
    const mod = info?.mod ?? {
      name,
      category: null,
      target: "data",
      enabled: true,
      why: null,
      steps: null,
      nexus: null,
      url: null,
      archive: null,
      subdir: null,
      fomod: {},
      nexusName: null,
      author: null,
      version: null,
      files: [],
      plugins: [],
      status: "installed",
      changed: false,
      warnings: [],
    };
    const rawAfter = info?.after ?? null;
    const anchor = lastRemovedForAnchor.get(rawAfter) ?? rawAfter;
    const at = anchor == null ? -1 : rows.findIndex((x) => x.mod.name === anchor);
    rows.splice(anchor != null && at < 0 ? rows.length : at + 1, 0, { mod, change: "remove" });
    lastRemovedForAnchor.set(rawAfter, mod.name);
  }
  for (const c of prop.changes ?? []) {
    const r = rows.find((x) => x.mod.name === c.name);
    if (r) r.change = "change";
  }
  for (const a of prop.adds ?? []) {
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
