import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

async function recoveryState(backend) {
  let source = await readFile(new URL('./state.svelte.js', import.meta.url), 'utf8');
  source = source.split('function applyPlugins')[0].replace(/^import .*;\r?\n/gm, '').replace(/\bexport /g, '');
  return new Function('backend', '$state', `${source}\nreturn { app, refreshPendingRecovery, reviewPendingRecovery, confirmPendingRecovery };`)(backend, x => x);
}

test('failed recovery inspection is visible and disables stale confirmation', async () => {
  const state = await recoveryState({ pendingRecovery: async () => { throw new Error('malformed journal'); } });
  state.app.pendingRecovery = { recoverable: true, identity: 'old' };
  state.app.confirmingRecovery = true;
  await state.refreshPendingRecovery();
  assert.match(state.app.recoveryError, /malformed journal/);
  assert.equal(state.app.confirmingRecovery, false);
  assert.equal(state.app.pendingRecovery, null);
});

test('confirmation sends the identity of the reviewed journal', async () => {
  let sent;
  const state = await recoveryState({
    pendingRecovery: async () => ({ recoverable: true, identity: 'reviewed' }),
    recoverPending: async (...args) => { sent = args; throw new Error('stop after capture'); },
  });
  await state.reviewPendingRecovery();
  await state.confirmPendingRecovery();
  assert.deepEqual(sent, [true, 'reviewed']);
});

test('out-of-order inspection cannot replace the current result', async () => {
  let resolveOld;
  let calls = 0;
  const state = await recoveryState({ pendingRecovery: () => ++calls === 1
    ? new Promise(resolve => { resolveOld = resolve; })
    : Promise.resolve({ recoverable: true, identity: 'new' }) });
  const old = state.refreshPendingRecovery();
  await state.reviewPendingRecovery();
  resolveOld({ recoverable: true, identity: 'old' });
  await old;
  assert.equal(state.app.pendingRecovery.identity, 'new');
  assert.equal(state.app.confirmingRecovery, true);
});
