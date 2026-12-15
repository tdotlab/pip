import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

async function stateFor(backend) {
  let source = await readFile(new URL('./state.svelte.js', import.meta.url), 'utf8');
  source = source.split('// --- Builder')[0].replace(/^import .*;\r?\n/gm, '').replace(/\bexport /g, '');
  return new Function('backend', '$state', `${source}\nreturn { app, pack, install, confirmReplaceFolders, cancelReplaceFolders };`)(backend, x => x);
}

test('replacement is not authorized until a separate confirmation', async () => {
  const calls = [];
  const state = await stateFor({
    install: async (_progress, approval) => { calls.push(approval); if (!approval) throw Error('mods\\Example is modified or its installed contents are unverified; back up your edits or pass --force/--replace-foreign to replace it (the old folder will be kept in .pip-mod-backups)'); return null; },
    loadPack: async () => null, pendingRecovery: async () => null, setup: async () => null,
    plugins: async () => ({ plugins: [], problems: [] }),
  });
  state.pack.path = 'recipe.toml';
  state.app.setup = { mo2: { path: 'instance' } };
  await state.install();
  assert.equal(state.app.confirmingReplacement, true);
  assert.equal(calls.length, 1);
  await state.confirmReplaceFolders();
  assert.equal(calls.length, 2);
  assert.deepEqual(calls[1], { recipePath: 'recipe.toml', instancePath: 'instance' });
});

test('conflicted recovery offers a recheck control', async () => {
  const source = await readFile(new URL('../App.svelte', import.meta.url), 'utf8');
  assert.match(source, /onclick=\{refreshPendingRecovery\}[^>]*>Recheck recovery/);
});

test('changed pack invalidates approval', async () => {
  let calls = 0;
  const state = await stateFor({ install: async () => { calls++; } });
  state.pack.path = 'other.toml';
  state.app.setup = { mo2: { path: 'instance' } };
  state.app.replacementContext = { recipePath: 'recipe.toml', instancePath: 'instance' };
  state.app.confirmingReplacement = true;
  await state.confirmReplaceFolders();
  assert.equal(calls, 0);
  assert.match(state.app.error, /changed/);
  assert.equal(state.app.confirmingReplacement, false);
});

test('cancelling approval never retries installation', async () => {
  let calls = 0;
  const state = await stateFor({ install: async () => { calls++; } });
  state.app.confirmingReplacement = true;
  state.app.replacementContext = { recipePath: 'recipe.toml', instancePath: 'instance' };
  state.cancelReplaceFolders();
  await state.confirmReplaceFolders();
  assert.equal(calls, 0);
  assert.equal(state.app.replacementContext, null);
});

test('a new ordinary install revokes a pending replacement approval', async () => {
  const state = await stateFor({ install: async () => null, loadPack: async () => null,
    pendingRecovery: async () => null, setup: async () => null, plugins: async () => ({ plugins: [] }) });
  state.app.confirmingReplacement = true;
  state.app.replacementContext = { recipePath: 'old', instancePath: 'old' };
  await state.install();
  assert.equal(state.app.confirmingReplacement, false);
  assert.equal(state.app.replacementContext, null);
});
