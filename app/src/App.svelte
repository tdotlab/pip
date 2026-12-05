<script>
  import { onMount } from "svelte";
  import { app, loadAll, initBuilder, openThread, builder } from "./lib/state.svelte.js";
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
    // Preview states: #signed-out shows Builder before sign-in, #new an empty chat.
    const h = location.hash;
    if (h === "#signed-out") builder.account = null;
    else if (!builder.account) builder.account = { type: "chatgpt", email: "you@example.com", planType: "plus" };
    if (h !== "#new") await openThread(builder.threads[0].id);
  });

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

<div class="shell" class:with-builder={app.builderOpen} style:--builder-w="{width}px">
  <TopBar />

  <main class="work">
    <div class="tabs" role="tablist">
      {#each tabs as [id, label]}
        <button role="tab" class="tab" class:on={app.tab === id} aria-selected={app.tab === id} onclick={() => (app.tab = id)}>{label}</button>
      {/each}
    </div>
    <div class="view">
      {#if app.tab === "mods"}<Mods />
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
  .tab.on { color: var(--strong); }
  .tab.on::after { content: ""; position: absolute; left: 10px; right: 10px; bottom: -1px; height: 2px; background: var(--amber); }
  .view { flex: 1; min-height: 0; display: flex; flex-direction: column; }

  @media (max-width: 1100px) {
    .shell.with-builder { grid-template-columns: minmax(0, 1fr); grid-template-areas: "top" "work" "status"; }
    .builder { position: fixed; right: 0; top: 48px; bottom: 26px; width: min(var(--builder-w), 92vw); z-index: 40; box-shadow: -12px 0 30px rgba(0, 0, 0, .4); }
  }
</style>
