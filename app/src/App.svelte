<script>
  import { onMount } from "svelte";
  import { app, pack, loadAll, initBuilder, openThread, builder, openRecipe, newPack, refreshSetup, refreshPlugins } from "./lib/state.svelte.js";
  import { inApp, openUrl } from "./lib/backend.js";
  import TopBar from "./lib/TopBar.svelte";
  import Mods from "./lib/Mods.svelte";
  import Plugins from "./lib/Plugins.svelte";
  import Downloads from "./lib/Downloads.svelte";
  import Setup from "./lib/Setup.svelte";
  import Builder from "./lib/Builder.svelte";
  import StatusBar from "./lib/StatusBar.svelte";

  let width = $state(Number(localStorage.getItem("pip.builderWidth")) || 420);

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
    const a = e.target.closest?.("a[href^='https://']");
    if (!a || !inApp) return;
    e.preventDefault();
    openUrl(a.href);
  }

  // Mod Organizer or the game may have changed things while the window was
  // in the background (MO2 rewrites the load order).
  function onfocus() {
    if (pack.installing || app.checking) return;
    refreshSetup();
    refreshPlugins();
  }

  const tabs = [
    ["mods", "Mods"],
    ["plugins", "Plugins"],
    ["downloads", "Downloads"],
    ["setup", "Setup"],
  ];

  function drag(e) {
    const startX = e.clientX;
    const startW = width;
    const move = (ev) => (width = Math.min(720, Math.max(340, startW + startX - ev.clientX)));
    const up = () => {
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
          {label}{#if id === "plugins" && app.plugins?.problems.length}<span class="count" aria-label="{app.plugins.problems.length} problems">{app.plugins.problems.length}</span>{/if}
        </button>
      {/each}
    </div>
    {#if app.error}
      <div class="error" role="alert">
        <span>{app.error}</span>
        <button class="btn small quiet" onclick={() => (app.error = null)}>Dismiss</button>
      </div>
    {/if}
    <div class="view">
      {#if pack.loaded && !pack.path && app.tab !== "setup"}
        <div class="empty">
          <h2>No pack open</h2>
          <p class="weak">A pack is a recipe file: the list of mods, in order, with why each one is there.</p>
          <div class="row">
            <button class="btn primary" onclick={openRecipe}>Open a recipe file…</button>
            <button class="btn" onclick={newPack}>New pack</button>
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
      <div class="grip" onpointerdown={drag} role="separator" aria-orientation="vertical" aria-label="Resize Builder"></div>
      <Builder />
    </aside>
  {/if}

  <StatusBar />
</div>

<style>
  .shell {
    height: 100%;
    display: grid;
    grid-template-rows: 48px minmax(0, 1fr) 26px;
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
  .grip { position: absolute; left: -3px; top: 0; bottom: 0; width: 6px; cursor: col-resize; z-index: 5; }
  .grip:hover { background: var(--amber-dim); }

  .tabs { display: flex; gap: 2px; padding: 0 12px; border-bottom: 1px solid var(--line); flex: none; }
  .tab {
    position: relative; height: 38px; padding: 0 12px; border: 0; background: none; cursor: pointer;
    color: var(--weak); font: 500 15px var(--cond);
  }
  .tab:hover { color: var(--strong); }
  .count { margin-left: 6px; padding: 0 5px; border-radius: 3px; background: var(--error); color: var(--well); font-size: 12px; }
  .tab.on { color: var(--strong); }
  .tab.on::after { content: ""; position: absolute; left: 10px; right: 10px; bottom: -1px; height: 2px; background: var(--amber); }
  .view { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .error {
    display: flex; align-items: flex-start; gap: 12px; margin: 10px 12px 0; padding: 8px 10px 8px 12px;
    border: 1px solid var(--error); border-radius: 6px; background: var(--side); color: var(--strong); white-space: pre-wrap;
  }
  .error span { flex: 1; }
  .empty { margin: 12vh auto 0; max-width: 46ch; text-align: center; }
  .empty h2 { margin: 0 0 6px; font: 600 22px var(--cond); color: var(--strong); }
  .empty .row { display: flex; gap: 8px; justify-content: center; margin-top: 16px; }

  @media (max-width: 1100px) {
    .shell.with-builder { grid-template-columns: minmax(0, 1fr); grid-template-areas: "top" "work" "status"; }
    .builder { position: fixed; right: 0; top: 48px; bottom: 26px; width: min(var(--builder-w), 92vw); z-index: 40; box-shadow: -12px 0 30px rgba(0, 0, 0, .4); }
  }
</style>
