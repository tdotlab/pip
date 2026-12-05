<script>
  import { app, pack, install, toInstall } from "./state.svelte.js";
  import { bytes, modSize } from "./format.js";
  import Menu from "./Menu.svelte";

  const pending = $derived(toInstall());
  const pendingSize = $derived(pending.reduce((s, m) => s + (modSize(m) || 0), 0));
  const progress = $derived(pack.installing ? Math.round((pack.installing.done / pack.installing.total) * 100) : 0);

  const packItems = $derived([
    { heading: "Packs" },
    { label: pack.name, hint: `${pack.mods.length} entries, installed into PipTest`, checked: true },
    { label: "Lean Vanilla+", hint: "31 entries, not installed" },
    { separator: true },
    { label: "New pack…" },
    { label: "Open a recipe file…" },
  ]);
</script>

<header class="top">
  <div class="brand">
    <svg width="22" height="22" viewBox="0 0 64 64" aria-hidden="true">
      <rect x="4" y="4" width="56" height="56" rx="12" fill="#2e2b27" stroke="#4a4540" />
      <circle cx="32" cy="32" r="10" fill="#f2a93b" />
    </svg>
    <span class="word">Pip</span>
  </div>

  <div class="pack">
    <Menu items={packItems} class="btn quiet packbtn" width={280}>
      {#snippet button()}<span class="packname">{pack.name || "…"}</span>{/snippet}
    </Menu>
    <span class="into weak">into <span class="strongish">PipTest</span>, profile Default</span>
  </div>

  <div class="actions">
    <button class="btn" title="Start New Vegas through Mod Organizer 2">Play</button>
    {#if pack.installing}
      <button class="btn primary installing" disabled aria-live="polite">
        <span class="bar" style:width="{progress}%"></span>
        <span class="lbl">Installing {progress}%</span>
      </button>
    {:else if pending.length}
      <button class="btn primary" onclick={install} title="Download and install into Mod Organizer 2">
        Install {pending.length} {pending.length === 1 ? "mod" : "mods"}
        <span class="size">{bytes(pendingSize)}</span>
      </button>
    {:else}
      <button class="btn primary" disabled title="Everything in the list is installed">Up to date</button>
    {/if}
    <button class="btn quiet toggle" class:on={app.builderOpen} aria-pressed={app.builderOpen} onclick={() => (app.builderOpen = !app.builderOpen)}>
      Builder
    </button>
  </div>
</header>

<style>
  .top {
    grid-area: top; display: flex; align-items: center; gap: 18px;
    padding: 0 10px 0 14px; background: var(--side); border-bottom: 1px solid var(--line);
  }
  .brand { display: flex; align-items: center; gap: 8px; }
  .word { font: 600 21px/1 var(--cond); color: var(--strong); letter-spacing: .01em; }
  .pack { display: flex; align-items: center; gap: 4px; min-width: 0; padding-left: 14px; border-left: 1px solid var(--line); height: 26px; }
  .pack :global(.packbtn) { height: 30px; padding: 0 8px; font: 600 16px var(--cond); color: var(--strong); }
  .packname { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .into { white-space: nowrap; font-size: 13.5px; overflow: hidden; text-overflow: ellipsis; }
  .strongish { color: var(--text); }
  .actions { margin-left: auto; display: flex; align-items: center; gap: 8px; }
  .size { font-weight: 500; opacity: .75; }
  .installing { position: relative; overflow: hidden; width: 150px; justify-content: center; color: var(--strong) !important; border-color: var(--amber-dim) !important; }
  .installing .bar { position: absolute; left: 0; top: 0; bottom: 0; background: var(--amber-dim); transition: width .2s linear; }
  .installing .lbl { position: relative; }
  .toggle.on { background: var(--raised); border-color: var(--line); color: var(--strong); }
  @media (max-width: 760px) { .into { display: none; } }
</style>
