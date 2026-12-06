<script>
  import { app, pack, install, toInstall, toApply, fixLoadOrder, play, selectPack, openRecipe, newPack } from "./state.svelte.js";
  import { bytes, modSize, plural } from "./format.js";
  import Menu from "./Menu.svelte";

  const pending = $derived(toInstall());
  const ticks = $derived(toApply());
  const pendingSize = $derived(pending.reduce((s, m) => s + (modSize(m) || 0), 0));
  const inst = $derived(pack.installing);
  const progress = $derived(inst?.total ? Math.round((inst.done / inst.total) * 100) : 0);
  const installLabel = $derived(
    !inst ? "" : inst.phase === "plan" ? "Planning…" : inst.phase === "install" ? `Installing ${inst.current}` : `Downloading ${progress}%`,
  );
  const mo2 = $derived(app.setup?.mo2);

  const packItems = $derived([
    { heading: "Packs" },
    ...app.packs.map((p) => ({
      label: p.name,
      hint: p.error ? "Can't be read" : `${plural(p.mods, "entry", "entries")}${p.installed ? `, installed into ${mo2?.instance ?? "MO2"}` : ""}`,
      checked: p.current,
      onselect: () => selectPack(p.path),
    })),
    ...(app.packs.length ? [{ separator: true }] : []),
    { label: "New pack", onselect: newPack },
    { label: "Open a recipe file…", onselect: openRecipe },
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
      {#snippet button()}<span class="packname">{pack.name || (pack.loaded ? "Open a pack" : "…")}</span>{/snippet}
    </Menu>
    {#if mo2}
      <span class="into weak">into <span class="strongish">{mo2.instance}</span>, profile {mo2.profile}</span>
    {:else if pack.loaded}
      <span class="into todo">No Mod Organizer instance found</span>
    {/if}
  </div>

  <div class="actions">
    <button class="btn" title="Start New Vegas through Mod Organizer 2" onclick={play} disabled={!mo2 || !!inst}>Play</button>
    {#if pack.installing}
      <button class="btn primary installing" disabled aria-live="polite">
        <span class="bar" style:width="{progress}%"></span>
        <span class="lbl">{installLabel}</span>
      </button>
    {:else if pack.proposal}
      <button class="btn primary" onclick={() => (app.builderOpen = true)} title="Accept or discard Builder's changes first">Builder's changes are waiting</button>
    {:else if pending.length}
      <button class="btn primary" onclick={install} title="Download and install into Mod Organizer 2">
        Install {pending.length} {pending.length === 1 ? "mod" : "mods"}
        <span class="size">{bytes(pendingSize)}</span>
      </button>
    {:else if ticks.length}
      <button class="btn primary" onclick={install} title="Switch mods on or off in Mod Organizer 2 to match the list">
        Apply {plural(ticks.length, "change")}
      </button>
    {:else if app.plugins?.fixable}
      <button class="btn primary" onclick={fixLoadOrder} disabled={app.checking} title="Some plugins load before a master they need. Installs nothing.">
        {app.checking ? "Fixing…" : "Fix load order"}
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
  .installing { position: relative; overflow: hidden; width: 210px; justify-content: center; color: var(--strong) !important; border-color: var(--amber-dim) !important; }
  .installing .bar { position: absolute; left: 0; top: 0; bottom: 0; background: var(--amber-dim); transition: width .2s linear; }
  .installing .lbl { position: relative; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .todo { color: var(--amber); font-size: 13.5px; }
  .toggle.on { background: var(--raised); border-color: var(--line); color: var(--strong); }
  @media (max-width: 760px) { .into { display: none; } }
</style>
