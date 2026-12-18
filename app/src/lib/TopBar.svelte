<script>
  import { app, pack, builder, install, toInstall, toApply, fixLoadOrder, play, selectPack, openRecipe, newPack, starterPack } from "./state.svelte.js";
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
    { label: "New pack from VNV Utilities", onselect: starterPack },
    { label: "Open a recipe file…", onselect: openRecipe },
  ]);
</script>

<header class="top">
  <div class="brand">
    <svg width="24" height="24" viewBox="0 0 64 64" aria-hidden="true">
      <defs>
        <linearGradient id="top-die" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stop-color="#28231c" />
          <stop offset="1" stop-color="#15120e" />
        </linearGradient>
      </defs>
      <rect x="4" y="4" width="56" height="56" rx="13" fill="url(#top-die)" stroke="#3a332a" stroke-width="2" />
      <circle cx="32" cy="32" r="10.5" fill="#d6443a" />
    </svg>
    <span class="word">Pip</span>
  </div>

  <div class="pack">
    <Menu items={packItems} class="btn quiet packbtn" width={290}>
      {#snippet button()}<span class="packname">{pack.name || (pack.loaded ? "Open a pack" : "…")}</span>{/snippet}
    </Menu>
    {#if mo2}
      <span class="into">
        <span class="weak">into</span>
        <span class="targetpill">
          <span class="strongish">{mo2.instance}</span>
          <span class="sep">·</span>
          <span class="weak">{mo2.profile}</span>
        </span>
      </span>
    {:else if pack.loaded}
      <span class="into todo">No Mod Organizer instance found</span>
    {/if}
  </div>

  <div class="actions">
    <button class="btn" title="Start New Vegas through Mod Organizer 2" onclick={play} disabled={!mo2 || !!inst}>
      <svg width="12" height="12" viewBox="0 0 12 12" fill="currentColor" aria-hidden="true">
        <path d="M2.5 1.8l7.5 4.2-7.5 4.2V1.8z" />
      </svg>
      <span>Play</span>
    </button>

    {#if pack.installing}
      <button class="btn primary installing" disabled aria-live="polite">
        <span class="bar" style:width="{progress}%"></span>
        <span class="lbl">{installLabel}</span>
      </button>
    {:else if pack.proposal}
      <button class="btn primary" onclick={() => (app.builderOpen = true)} title="Accept or discard Builder's changes first">
        Builder's changes are waiting
      </button>
    {:else if pending.length}
      <button class="btn primary" onclick={install} title="Download and install into Mod Organizer 2">
        <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M8 2.5v8M4.75 7.5L8 10.75l3.25-3.25M3 13.25h10" />
        </svg>
        <span>Install {pending.length} {pending.length === 1 ? "mod" : "mods"}</span>
        <span class="size mono">{bytes(pendingSize)}</span>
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
      <button class="btn primary" disabled title="Everything in the list is installed">
        <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M3.5 8.5l3 3 6-6.5" />
        </svg>
        <span>Up to date</span>
      </button>
    {/if}

    <button class="btn quiet toggle" class:on={app.builderOpen} aria-pressed={app.builderOpen} onclick={() => (app.builderOpen = !app.builderOpen)}>
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <rect x="2" y="2.5" width="12" height="11" rx="1.8" />
        <path d="M10 2.5v11" />
      </svg>
      <span>Builder</span>
      {#if builder.working || pack.proposal}
        <span class="bdot" class:pulse={builder.working} title={builder.working ? "Builder is working" : "Changes waiting"}></span>
      {/if}
    </button>
  </div>
</header>

<style>
  .top {
    grid-area: top; display: flex; align-items: center; gap: 16px;
    padding: 0 10px 0 14px; background: var(--side); border-bottom: 1px solid var(--line);
  }
  .brand { display: flex; align-items: center; gap: 9px; flex: none; }
  .word { font: 600 20px/1 var(--cond); color: var(--strong); letter-spacing: 0.02em; }

  .pack {
    display: flex; align-items: center; gap: 6px; min-width: 0;
    padding-left: 14px; border-left: 1px solid var(--line); height: 26px;
  }
  .pack :global(.packbtn) { height: 30px; padding: 0 8px; font: 600 15.5px var(--cond); color: var(--strong); }
  .packname { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .into { display: inline-flex; align-items: center; gap: 7px; white-space: nowrap; font-size: 13px; overflow: hidden; text-overflow: ellipsis; }
  .targetpill {
    display: inline-flex; align-items: center; gap: 5px;
    padding: 2px 8px; border-radius: 4px;
    background: var(--bg); border: 1px solid var(--line-soft);
  }
  .strongish { color: var(--text); font-weight: 500; }
  .sep { color: var(--weak); opacity: 0.6; }

  .actions { margin-left: auto; display: flex; align-items: center; gap: 8px; }
  .size { font-weight: 500; font-size: 12px; opacity: 0.82; }

  .installing {
    position: relative; overflow: hidden; width: 224px; justify-content: center;
    background: var(--well) !important; color: var(--strong) !important;
    border-color: var(--accent-dim) !important; opacity: 1 !important;
  }
  .installing .bar {
    position: absolute; left: 0; top: 0; bottom: 0;
    background: linear-gradient(90deg, var(--accent-soft) 0%, var(--accent-dim) 100%);
    transition: width 180ms linear;
  }
  .installing .lbl { position: relative; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .todo { color: var(--accent); font-size: 13px; }

  .toggle.on { background: var(--raised); border-color: var(--line); color: var(--strong); }
  .bdot { width: 6px; height: 6px; border-radius: 50%; background: var(--accent); flex: none; }
  .bdot.pulse { animation: bdot-pulse 1.1s ease-in-out infinite; }
  @keyframes bdot-pulse { 50% { opacity: 0.25; } }

  @media (max-width: 780px) { .into { display: none; } }
</style>
