<script>
  import { onMount } from "svelte";
  import { app, pack, loadAll, initBuilder, openThread, builder, openRecipe, newPack, starterPack, refreshSetup, refreshPlugins, openExternalUrl, refreshPendingRecovery, reviewPendingRecovery, cancelPendingRecovery, confirmPendingRecovery, confirmReplaceFolders, cancelReplaceFolders } from "./lib/state.svelte.js";
  import { inApp } from "./lib/backend.js";
  import { cancelRecording } from "./lib/speech.svelte.js";
  import TopBar from "./lib/TopBar.svelte";
  import Mods from "./lib/Mods.svelte";
  import Plugins from "./lib/Plugins.svelte";
  import Downloads from "./lib/Downloads.svelte";
  import Setup from "./lib/Setup.svelte";
  import Builder from "./lib/Builder.svelte";
  import StatusBar from "./lib/StatusBar.svelte";

  let width = $state(Number(localStorage.getItem("pip.builderWidth")) || 420);
  let dragging = $state(false);

  onMount(async () => {
    await loadAll();
    await initBuilder();
    if (inApp) return;
    // Browser preview states: #signed-out and #welcome show Builder around sign-in, #new an empty chat.
    const h = location.hash;
    if (h === "#signed-out") builder.auth = "signedOut";
    if (h === "#welcome") builder.welcomed = false;
    if (h !== "#new" && builder.threads.length) await openThread(builder.threads[0].id);
  });

  // The app's webview doesn't open new windows; web links go to the browser.
  function onclick(e) {
    const a = e.target.closest?.("a[href^='https://'], a[href^='http://']");
    if (!a) return;
    if (a.href.startsWith("http://")) {
      e.preventDefault();
      app.error = "Only https:// links can open in your browser.";
      return;
    }
    if (!inApp) return;
    e.preventDefault();
    openExternalUrl(a.href);
  }

  $effect(() => {
    if (!app.builderOpen || builder.auth !== "signedIn") {
      cancelRecording();
    }
  });

  // Mod Organizer or the game may have changed things while the window was
  // in the background (MO2 rewrites the load order).
  function onfocus() {
    if (pack.installing || app.checking) return;
    refreshSetup();
    refreshPlugins();
  }

  const setupNeedsAttention = $derived(
    app.setup && (!app.setup.game.xnvse || app.setup.game.patched4gb === false || (app.nexus && !app.nexus.connected)),
  );

  const tabs = [
    ["mods", "Mods"],
    ["plugins", "Plugins"],
    ["downloads", "Downloads"],
    ["setup", "Setup"],
  ];

  function drag(e) {
    dragging = true;
    const startX = e.clientX;
    const startW = width;
    const move = (ev) => (width = Math.min(720, Math.max(340, startW + startX - ev.clientX)));
    const up = () => {
      dragging = false;
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      localStorage.setItem("pip.builderWidth", String(width));
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }
</script>

<svelte:window {onclick} {onfocus} />

<div class="shell" class:with-builder={app.builderOpen} style:--builder-w="{width}px">
  <TopBar />

  <main class="work">
    <div class="tabs" role="tablist">
      {#each tabs as [id, label]}
        <button role="tab" class="tab" class:on={app.tab === id} aria-selected={app.tab === id} onclick={() => (app.tab = id)}>
          <svg class="ticon" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            {#if id === "mods"}
              <path d="M2.5 5.2L8 2.5l5.5 2.7L8 8 2.5 5.2z" />
              <path d="M2.5 8.3L8 11l5.5-2.7" />
              <path d="M2.5 11.4L8 14.1l5.5-2.7" />
            {:else if id === "plugins"}
              <rect x="2.5" y="2.5" width="4.5" height="4.5" rx="1" />
              <rect x="9" y="2.5" width="4.5" height="4.5" rx="1" />
              <rect x="2.5" y="9" width="4.5" height="4.5" rx="1" />
              <path d="M9 11.25h4.5M11.25 9v4.5" />
            {:else if id === "downloads"}
              <path d="M8 2.5v8" />
              <path d="M4.75 7.5L8 10.75l3.25-3.25" />
              <path d="M3 13.25h10" />
            {:else}
              <path d="M2.5 4.5h11M2.5 8h11M2.5 11.5h11" />
              <circle cx="5.5" cy="4.5" r="1.4" fill="var(--bg)" />
              <circle cx="10.5" cy="8" r="1.4" fill="var(--bg)" />
              <circle cx="6.5" cy="11.5" r="1.4" fill="var(--bg)" />
            {/if}
          </svg>
          <span>{label}</span>
          {#if id === "plugins" && app.plugins?.problems.length}
            <span class="count" aria-label="{app.plugins.problems.length} problems">{app.plugins.problems.length}</span>
          {:else if id === "setup" && setupNeedsAttention}
            <span class="attndot" title="Setup needs attention"></span>
          {/if}
        </button>
      {/each}
    </div>
    {#if app.recoveryError}
      <div class="recovery" role="alert">
        <strong>Could not inspect interrupted installation recovery</strong>
        <p>{app.recoveryError}</p>
        <p>Recovery is unavailable until the journal can be inspected.</p>
        <button class="btn small" onclick={reviewPendingRecovery}>Retry inspection</button>
      </div>
    {/if}
    {#if app.pendingRecovery}
      {@const rec = app.pendingRecovery}
      <div class="recovery" role="alert">
        <div class="rec-head">
          <strong>Interrupted installation needs recovery{rec.modName ? `: ${rec.modName}` : ""}</strong>
          <p>{rec.message}</p>
          <p class="mono">Journal: {rec.journalPath}</p>
        </div>
        {#if rec.conflicts?.length}
          <ul class="rec-list rec-conflicts">
            {#each rec.conflicts as c}
              <li>{c}</li>
            {/each}
          </ul>
          <button class="btn small" disabled={app.recovering} onclick={refreshPendingRecovery}>Recheck recovery</button>
        {/if}
        {#if app.confirmingRecovery && rec.recoverable}
          <div class="rec-confirm">
            <p class="weak">Review what recovery will change before confirming:</p>
            {#if rec.overwritten?.length || rec.removed?.length}
              <p class="mono">Restore: {[...(rec.overwritten ?? []), ...(rec.removed ?? [])].join(", ")}</p>
            {/if}
            {#if rec.created?.length}
              <p class="mono">Remove newly created: {rec.created.join(", ")}</p>
            {/if}
            <div class="row">
              <button class="btn primary small" disabled={app.recovering} onclick={confirmPendingRecovery}>
                {app.recovering ? "Recovering…" : "Confirm recovery"}
              </button>
              <button class="btn small quiet" disabled={app.recovering} onclick={cancelPendingRecovery}>Cancel</button>
            </div>
          </div>
        {:else if rec.recoverable}
          <div class="row">
            <button class="btn small" onclick={reviewPendingRecovery}>Review &amp; recover…</button>
          </div>
        {/if}
      </div>
    {/if}
    {#if app.recoveryNotice}
      <div class="notice" role="status">
        <span>{app.recoveryNotice}</span>
        <button class="btn small quiet" onclick={() => (app.recoveryNotice = null)}>Dismiss</button>
      </div>
    {/if}
    {#if app.confirmingReplacement}
      <div class="recovery" role="alert">
        <strong>Replace existing mod folders?</strong>
        <p>This retry may replace any modified, unverified, or non-Pip mod folder needed by this pack, including folders changed after this warning. Their existing contents will be moved to .pip-mod-backups beside the physical mods directory.</p>
        <p class="mono">Pack: {app.replacementContext.recipePath}<br />Instance: {app.replacementContext.instancePath}</p>
        <div class="row">
          <button class="btn primary small" onclick={confirmReplaceFolders}>Replace folders and retry</button>
          <button class="btn small" onclick={cancelReplaceFolders}>Cancel</button>
        </div>
      </div>
    {/if}
    {#if app.error}
      <div class="error" role="alert">
        <svg class="erricon" width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <circle cx="8" cy="8" r="6.25" />
          <path d="M8 5v3.5M8 11.2h.01" />
        </svg>
        <span>{app.error}</span>
        <button class="btn small quiet" onclick={() => (app.error = null)}>Dismiss</button>
      </div>
    {/if}
    <div class="view">
      {#if pack.loaded && !pack.path && app.tab !== "setup"}
        <div class="empty">
          <h2>No pack open</h2>
          <p class="weak">A pack is a recipe file: the list of mods, in order, with why each one is there.</p>
          <p class="weak">New here? Start from VNV Utilities: the engine fixes and script extenders every New Vegas list begins with, from the Viva New Vegas guide.</p>
          <div class="row">
            <button class="btn primary" onclick={starterPack}>Start from VNV Utilities</button>
            <button class="btn" onclick={openRecipe}>Open a recipe file…</button>
            <button class="btn" onclick={newPack}>Empty pack</button>
          </div>
        </div>
      {:else if app.tab === "mods"}<Mods />
      {:else if app.tab === "plugins"}<Plugins />
      {:else if app.tab === "downloads"}<Downloads />
      {:else}<Setup />{/if}
    </div>
  </main>

  {#if app.builderOpen}
    <aside class="builder">
      <div class="grip" class:dragging onpointerdown={drag} role="separator" aria-orientation="vertical" aria-label="Resize Builder"></div>
      <Builder />
    </aside>
  {/if}

  <StatusBar />
</div>

<style>
  .shell {
    height: 100%;
    display: grid;
    grid-template-rows: 50px minmax(0, 1fr) 26px;
    grid-template-columns: minmax(0, 1fr);
    grid-template-areas: "top" "work" "status";
  }
  .shell.with-builder {
    grid-template-columns: minmax(0, 1fr) var(--builder-w);
    grid-template-areas: "top top" "work builder" "status status";
  }
  .work { grid-area: work; display: flex; flex-direction: column; min-width: 0; min-height: 0; }
  .builder {
    grid-area: builder; position: relative; min-height: 0;
    background: var(--side); border-left: 1px solid var(--line);
  }
  .grip {
    position: absolute; left: -3px; top: 0; bottom: 0; width: 6px;
    cursor: col-resize; z-index: 5; transition: background 120ms ease;
  }
  .grip::after {
    content: ""; position: absolute; left: 2.5px; top: 50%; transform: translateY(-50%);
    width: 1px; height: 28px; border-radius: 1px; background: var(--line-hi); opacity: 0;
    transition: opacity 120ms ease;
  }
  .grip:hover, .grip.dragging { background: var(--line); }
  .grip:hover::after, .grip.dragging::after { opacity: 1; background: var(--weak); }

  .tabs {
    display: flex; align-items: stretch; gap: 2px; padding: 0 12px;
    background: var(--bg); border-bottom: 1px solid var(--line); flex: none;
  }
  .tab {
    position: relative; display: inline-flex; align-items: center; gap: 7px;
    height: 38px; padding: 0 12px; border: 0; background: none; cursor: pointer;
    color: var(--weak); font: 500 14.5px var(--cond); letter-spacing: 0.01em;
    transition: color 120ms ease;
  }
  .tab:hover { color: var(--strong); }
  .ticon { opacity: 0.72; flex: none; transition: opacity 120ms ease, color 120ms ease; }
  .tab:hover .ticon, .tab.on .ticon { opacity: 1; }
  .tab.on { color: var(--strong); }
  .tab.on::after {
    content: ""; position: absolute; left: 8px; right: 8px; bottom: -1px;
    height: 2px; border-radius: 2px 2px 0 0; background: var(--strong);
  }
  .count {
    padding: 0 6px; border-radius: 999px;
    background: var(--accent-fill); color: var(--accent-ink); font: 600 11.5px/16px var(--sans);
  }
  .attndot {
    width: 6px; height: 6px; border-radius: 50%; background: var(--accent);
  }

  .view { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .error {
    display: flex; align-items: center; gap: 10px; margin: 10px 12px 0; padding: 8px 10px 8px 12px;
    border: 1px solid var(--error-border); border-left: 3px solid var(--error);
    border-radius: 6px; background: var(--error-soft); color: var(--strong); white-space: pre-wrap;
  }
  .erricon { color: var(--error); flex: none; }
  .error span { flex: 1; font-size: 13.5px; }
  .recovery {
    display: flex; flex-direction: column; gap: 8px;
    margin: 10px 12px 0; padding: 10px 12px;
    border: 1px solid var(--error-border); border-left: 3px solid var(--accent);
    border-radius: 6px; background: var(--error-soft); color: var(--strong); font-size: 13.5px;
  }
  .rec-head p { margin: 4px 0 0; }
  .rec-list { margin: 0; padding-left: 18px; }
  .rec-conflicts { color: var(--error); }
  .rec-confirm { display: flex; flex-direction: column; gap: 6px; padding-top: 4px; }
  .rec-confirm p { margin: 0; font-size: 12.5px; }
  .recovery .row { display: flex; gap: 8px; align-items: center; }
  .notice {
    display: flex; align-items: center; gap: 10px;
    margin: 10px 12px 0; padding: 8px 10px 8px 12px;
    border: 1px solid var(--line-hi); border-left: 3px solid var(--ok, #16a34a);
    border-radius: 6px; background: var(--side); color: var(--strong); font-size: 13.5px;
  }
  .notice span { flex: 1; }
  .empty { margin: 12vh auto 0; max-width: 46ch; text-align: center; }
  .empty h2 { margin: 0 0 6px; font: 600 22px var(--cond); color: var(--strong); }
  .empty .row { display: flex; gap: 8px; justify-content: center; margin-top: 16px; }

  @media (max-width: 1100px) {
    .shell.with-builder { grid-template-columns: minmax(0, 1fr); grid-template-areas: "top" "work" "status"; }
    .builder {
      position: fixed; right: 0; top: 50px; bottom: 26px;
      width: min(var(--builder-w), 92vw); z-index: 40;
      box-shadow: -16px 0 40px rgba(0, 0, 0, .55);
    }
  }
</style>
