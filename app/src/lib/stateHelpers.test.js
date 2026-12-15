import test from "node:test";
import assert from "node:assert/strict";
import { accountKey, buildListRows, createAccountSync, shouldClearAndReloadModels } from "./stateHelpers.js";

test("switching account or expiring clears stale models and reloads on new account", () => {
  const prev = accountKey({ auth: "signedIn", method: "chatgpt", provider: null, email: "a@example.com" });

  // Signing out or expiring must clear models so stale IDs are not kept.
  assert.deepEqual(
    shouldClearAndReloadModels(prev, { state: "expired", method: null, provider: null, email: "a@example.com" }, 3),
    { clear: true, reload: false },
  );

  // Switching to another ChatGPT account must clear & reload even when old models were loaded.
  assert.deepEqual(
    shouldClearAndReloadModels(prev, { state: "signedIn", method: "chatgpt", provider: null, email: "b@example.com" }, 3),
    { clear: true, reload: true },
  );

  // Switching from ChatGPT to an OpenRouter API key must clear & reload.
  assert.deepEqual(
    shouldClearAndReloadModels(prev, { state: "signedIn", method: "apiKey", provider: "openrouter.ai", email: null }, 3),
    { clear: true, reload: true },
  );

  // Same account with models already loaded should not redundantly reload.
  assert.deepEqual(
    shouldClearAndReloadModels(prev, { state: "signedIn", method: "chatgpt", provider: null, email: "a@example.com" }, 3),
    { clear: false, reload: false },
  );

  // Replacing API key or changing base path on the SAME host must clear & reload models.
  const sameHostKeyA = accountKey({
    auth: "signedIn",
    method: "apiKey",
    provider: "proxy.example.com",
    email: null,
    credentialId: "cred-a",
  });
  assert.deepEqual(
    shouldClearAndReloadModels(
      sameHostKeyA,
      { state: "signedIn", method: "apiKey", provider: "proxy.example.com", email: null, credentialId: "cred-b" },
      4,
    ),
    { clear: true, reload: true },
  );
});

test("buildListRows preserves removed mods after reload when pack.mods already dropped them", () => {
  const postReloadMods = [{ name: "Keep", category: "Core", target: "data", enabled: true, files: [] }];
  const proposal = {
    adds: [],
    removes: ["DropMe"],
    removedMods: [
      {
        after: "Keep",
        mod: { name: "DropMe", category: "Fixes", target: "data", enabled: true, why: "old fix", files: [] },
      },
    ],
    changes: [],
  };

  const rows = buildListRows(postReloadMods, proposal);
  assert.equal(rows.length, 2);
  assert.equal(rows[0].mod.name, "Keep");
  assert.equal(rows[0].change, null);
  assert.equal(rows[1].mod.name, "DropMe");
  assert.equal(rows[1].change, "remove");
  assert.equal(rows[1].mod.category, "Fixes");
});

test("buildListRows preserves order for adjacent removed mods", () => {
  const keepOnly = [{ name: "Keep", category: "Core", target: "data", enabled: true, files: [] }];
  const mod = (name) => ({ name, category: "Fixes", target: "data", enabled: true, files: [] });

  // Shared anchor (e.g. both anchored after Keep) must not reverse Drop1 and Drop2.
  const sharedAfter = buildListRows(keepOnly, {
    adds: [],
    removes: ["Drop1", "Drop2"],
    removedMods: [
      { after: "Keep", mod: mod("Drop1") },
      { after: "Keep", mod: mod("Drop2") },
    ],
    changes: [],
  });
  assert.deepEqual(
    sharedAfter.map((r) => r.mod.name),
    ["Keep", "Drop1", "Drop2"],
  );

  // Shared top anchor (after: null) must also preserve order.
  const sharedTop = buildListRows(keepOnly, {
    adds: [],
    removes: ["Top1", "Top2"],
    removedMods: [
      { after: null, mod: mod("Top1") },
      { after: null, mod: mod("Top2") },
    ],
    changes: [],
  });
  assert.deepEqual(
    sharedTop.map((r) => r.mod.name),
    ["Top1", "Top2", "Keep"],
  );

  // Chained anchors (Drop2 after Drop1) must also preserve order.
  const chained = buildListRows(keepOnly, {
    adds: [],
    removes: ["Drop1", "Drop2"],
    removedMods: [
      { after: "Keep", mod: mod("Drop1") },
      { after: "Drop1", mod: mod("Drop2") },
    ],
    changes: [],
  });
  assert.deepEqual(
    chained.map((r) => r.mod.name),
    ["Keep", "Drop1", "Drop2"],
  );
});

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("concurrent refreshAccount and loadModels ignore stale responses after sign-out or account switch", async () => {
  const builder = {
    auth: "unknown",
    email: null,
    method: null,
    provider: null,
    welcomed: false,
    signingIn: null,
    working: false,
    models: [],
    model: null,
    modelError: null,
  };
  const statusQueue = [];
  const modelsQueue = [];
  const sync = createAccountSync({
    builder,
    getStatus: () => statusQueue.shift().promise,
    listModels: () => modelsQueue.shift().promise,
    pickModel: () => {
      builder.model = builder.models[0]?.id ?? null;
    },
  });

  // 1. Account A starts loading models; before models finish, user signs out.
  const s1 = deferred();
  const m1 = deferred();
  statusQueue.push(s1);
  modelsQueue.push(m1);
  const p1 = sync.refreshAccount();
  s1.resolve({ state: "signedIn", method: "chatgpt", provider: null, email: "a@example.com", welcomed: true });
  await Promise.resolve();
  await Promise.resolve();

  const s2 = deferred();
  statusQueue.push(s2);
  const p2 = sync.refreshAccount();
  s2.resolve({ state: "signedOut", method: null, provider: null, email: null, welcomed: false });
  await p2;
  assert.equal(builder.auth, "signedOut");
  assert.deepEqual(builder.models, []);

  // Late response from Account A's listModels must NOT repopulate signed-out state.
  m1.resolve([{ id: "gpt-a" }]);
  await p1;
  assert.equal(builder.auth, "signedOut");
  assert.deepEqual(builder.models, []);
  assert.equal(builder.model, null);

  // 2. Slow status for Account A resolves AFTER newer status + models for Account B.
  const sA = deferred();
  const sB = deferred();
  const mB = deferred();
  statusQueue.push(sA, sB);
  modelsQueue.push(mB);
  const pA = sync.refreshAccount();
  const pB = sync.refreshAccount();
  sB.resolve({ state: "signedIn", method: "apiKey", provider: "openrouter.ai", email: null, welcomed: true });
  mB.resolve([{ id: "openrouter/model-b" }]);
  await pB;
  assert.equal(builder.provider, "openrouter.ai");
  assert.deepEqual(builder.models, [{ id: "openrouter/model-b" }]);

  sA.resolve({ state: "signedIn", method: "chatgpt", provider: null, email: "old@example.com", welcomed: true });
  await pA;
  assert.equal(builder.provider, "openrouter.ai");
  assert.equal(builder.email, null);
  assert.deepEqual(builder.models, [{ id: "openrouter/model-b" }]);

  // 3. Slow failing model fetch from an earlier call must not overwrite newer loaded models.
  const mOldErr = deferred();
  const mNewOk = deferred();
  modelsQueue.push(mOldErr, mNewOk);
  const lm1 = sync.loadModels();
  const lm2 = sync.loadModels();
  mNewOk.resolve([{ id: "fresh-model" }]);
  await lm2;
  mOldErr.reject(new Error("stale 401"));
  await lm1;
  assert.deepEqual(builder.models, [{ id: "fresh-model" }]);
  assert.equal(builder.model, "fresh-model");
  assert.equal(builder.modelError, null);
});
