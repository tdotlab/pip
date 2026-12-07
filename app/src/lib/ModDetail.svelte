<script>
  import { app, pack, markStep, toggleEnabled, decide, findPendingTurn } from "./state.svelte.js";
  import { bytes } from "./format.js";

  let { row } = $props();
  const m = $derived(row.mod);
  const choices = $derived(Object.entries(m.fomod || {}));
  const where = $derived(
    m.target === "game-root" ? "The game folder, next to FalloutNV.exe. Pip keeps a list of what it put there." : m.target === "manual" ? null : "Its own mod folder in Mod Organizer 2.",
  );

  // The proposal may come from a conversation that isn't open in Builder.
  const decidePending = (accept) => decide(findPendingTurn(), accept);
</script>

<section class="detail" aria-label="Details for {m.name}">
  <div class="title">
    <h2>{m.name}</h2>
    {#if m.nexus}
      <span class="by">
        {#if m.nexusName && m.nexusName !== m.name}{m.nexusName}{/if}
        {#if m.author}<span class="weak">by</span> {m.author}{/if}
      </span>
      <a class="nexus btn quiet small" href="https://www.nexusmods.com/newvegas/mods/{m.nexus}" target="_blank" rel="noreferrer">
        <span>Nexus page</span>
        <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M3.5 8.5l5-5M4.5 3.5h4v4" />
        </svg>
      </a>
    {/if}
    <div class="acts">
      {#if row.change === "add"}
        <span class="note">Suggested by Builder</span>
        <button class="btn small" onclick={() => (app.builderOpen = true)}>See why</button>
        <button class="btn small" onclick={() => decidePending(false)}>Discard</button>
        <button class="btn small primary" onclick={() => decidePending(true)}>Accept changes</button>
      {:else if m.target === "manual"}
        {#if m.status === "done"}
          <button class="btn small" disabled={!!pack.proposal} onclick={() => markStep(m, false)}>Mark as not done</button>
        {:else if m.enabled}
          <button class="btn small primary" disabled={!!pack.proposal} onclick={() => markStep(m, true)}>Mark as done</button>
        {/if}
      {:else}
        <button class="btn small" disabled={!!pack.proposal} onclick={() => toggleEnabled(m)}>{m.enabled ? "Turn off" : "Turn on"}</button>
      {/if}
    </div>
  </div>

  <div class="cols">
    <div class="col main">
      {#if m.target === "manual"}
        <h3>What to do</h3>
        <p class="steps">{m.steps}</p>
        <p class="weak small">Pip can't do this step for you: it runs a program or changes files outside Mod Organizer 2.</p>
      {:else}
        <h3>Why it's here</h3>
        <p>{m.why || "No reason written yet."}</p>
        {#if where}
          <h3>Installs to</h3>
          <p>{where}</p>
        {/if}
        {#if m.url || m.archive || m.subdir}
          <h3>Source details</h3>
          <p class="small mono srcmeta">
            {#if m.url}URL: {m.url}{/if}
            {#if m.archive}Archive: {m.archive}{/if}
            {#if m.subdir}{m.url || m.archive ? " · " : ""}Subdir: {m.subdir}{/if}
          </p>
        {/if}
      {/if}
    </div>

    {#if m.files?.length}
      <div class="col sidecol">
        <h3>Files</h3>
        <ul class="files">
          {#each m.files as f}
            <li><span class="fname">{f.name}</span><span class="weak mono">{f.version ?? ""}</span><span class="fsize mono">{bytes(f.size) || "size unknown"}</span></li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if choices.length || m.plugins?.length}
      <div class="col sidecol">
        {#if choices.length}
          <h3>Installer choices</h3>
          <dl class="choices">
            {#each choices as [group, opts]}
              <dt>{group}</dt>
              <dd>{opts.join(", ")}</dd>
            {/each}
          </dl>
        {/if}
        {#if m.plugins?.length}
          <h3>Plugins</h3>
          <ul class="plain">
            {#each m.plugins as p}<li class="mono">{p}</li>{/each}
          </ul>
        {/if}
      </div>
    {/if}
  </div>
</section>

<style>
  .detail {
    flex: none; height: 232px; overflow: auto;
    border-top: 1px solid var(--line); background: var(--side);
    padding: 12px 16px 16px;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.02);
  }
  .title {
    display: flex; align-items: center; gap: 10px; flex-wrap: wrap;
    padding-bottom: 10px; border-bottom: 1px solid var(--line-soft);
  }
  h2 { margin: 0; font: 600 20px/1.2 var(--cond); color: var(--strong); }
  .by { font-size: 13.5px; }
  .nexus { color: var(--link); text-decoration: none; }
  .nexus:hover { color: var(--strong); text-decoration: none; }
  .acts { margin-left: auto; display: flex; gap: 8px; align-items: center; }
  .note { color: var(--accent); font-size: 13px; margin-right: 4px; }

  .cols { display: flex; gap: 28px; margin-top: 12px; }
  .col { min-width: 0; flex: 1; }
  .col.main { flex: 1.3; max-width: 62ch; }
  .sidecol { padding-left: 24px; border-left: 1px solid var(--line-soft); }

  h3 { margin: 12px 0 4px; font: 600 13px var(--cond); color: var(--weak); letter-spacing: 0.02em; }
  h3:first-child { margin-top: 0; }
  p { margin: 0 0 6px; line-height: 1.5; }
  .steps { color: var(--strong); }
  .srcmeta { color: var(--text); word-break: break-all; }
  .small { font-size: 12.5px; }

  .files, .plain { list-style: none; margin: 0; padding: 0; }
  .files li { display: grid; grid-template-columns: minmax(0, 1fr) auto auto; gap: 10px; padding: 2px 0; font-size: 13px; align-items: baseline; }
  .fname { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--strong); }
  .fsize { text-align: right; min-width: 64px; font-size: 12px; }
  .plain li { font-size: 12.5px; padding: 1px 0; color: var(--text); }
  .choices { display: grid; grid-template-columns: auto 1fr; gap: 3px 12px; margin: 0; font-size: 13px; }
  dt { color: var(--weak); }
  dd { margin: 0; color: var(--strong); }
</style>
