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
      <a class="nexus" href="https://www.nexusmods.com/newvegas/mods/{m.nexus}" target="_blank" rel="noreferrer">Nexus page</a>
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
      {/if}
    </div>

    {#if m.files?.length}
      <div class="col">
        <h3>Files</h3>
        <ul class="files">
          {#each m.files as f}
            <li><span class="fname">{f.name}</span><span class="weak">{f.version ?? ""}</span><span class="fsize">{bytes(f.size) || "size unknown"}</span></li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if choices.length || m.plugins?.length}
      <div class="col">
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
            {#each m.plugins as p}<li>{p}</li>{/each}
          </ul>
        {/if}
      </div>
    {/if}
  </div>
</section>

<style>
  .detail { flex: none; height: 232px; overflow: auto; border-top: 1px solid var(--line); background: var(--side); padding: 12px 16px 16px; }
  .title { display: flex; align-items: baseline; gap: 12px; flex-wrap: wrap; }
  h2 { margin: 0; font: 600 21px/1.2 var(--cond); color: var(--strong); }
  .by { font-size: 13.5px; }
  .nexus { font-size: 13.5px; }
  .acts { margin-left: auto; display: flex; gap: 8px; align-items: center; align-self: center; }
  .note { color: var(--amber); font-size: 13px; margin-right: 4px; }
  .cols { display: flex; gap: 32px; margin-top: 10px; }
  .col { min-width: 0; flex: 1; }
  .col.main { flex: 1.3; max-width: 62ch; }
  h3 { margin: 10px 0 3px; font: 500 13.5px var(--cond); color: var(--weak); }
  h3:first-child { margin-top: 0; }
  p { margin: 0 0 6px; }
  .steps { color: var(--strong); }
  .small { font-size: 12.5px; }
  .files, .plain { list-style: none; margin: 0; padding: 0; }
  .files li { display: grid; grid-template-columns: minmax(0, 1fr) auto auto; gap: 10px; padding: 2px 0; font-size: 13.5px; }
  .fname { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fsize { text-align: right; min-width: 64px; }
  .plain li { font-size: 13.5px; padding: 1px 0; }
  .choices { display: grid; grid-template-columns: auto 1fr; gap: 2px 12px; margin: 0; font-size: 13.5px; }
  dt { color: var(--weak); }
  dd { margin: 0; color: var(--strong); }
</style>
