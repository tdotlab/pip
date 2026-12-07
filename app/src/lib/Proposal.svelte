<script>
  import { app, pack, decide, setAside, selectMod, toInstall } from "./state.svelte.js";
  import { bytes, modSize, plural } from "./format.js";

  // Builder's edit to the recipe, shown as what it does to the list.
  let { turn = null } = $props();
  const a = $derived(turn?.approval ?? { state: "pending", proposal: pack.proposal });
  const p = $derived(a.proposal);
  const size = $derived((p?.adds ?? []).reduce((s, x) => s + (modSize(x.mod) || 0), 0));
  const waiting = $derived(toInstall().length);
  const packChanges = $derived(p?.packChanges ?? []);
  const canAccept = $derived(p?.canAccept ?? !p?.error);

  const parts = $derived(
    [
      packChanges.length && "pack details changed",
      p?.adds?.length && `${plural(p.adds.length, "mod")} added`,
      p?.removes?.length && `${plural(p.removes.length, "mod")} removed`,
      p?.changes?.length && `${plural(p.changes.length, "mod")} changed`,
    ]
      .filter(Boolean)
      .join(", "),
  );

  function show(name) {
    app.tab = "mods";
    selectMod(name);
  }
</script>

<div class="card" class:pending={a.state === "pending"}>
  <div class="head">
    <span class="title">{turn ? `Changes to ${pack.name}` : "Builder's changes from an earlier session"}</span>
    {#if p.error}
      <span class="bad">{p.error}</span>
    {:else}
      <span class="weak">{parts || "Only comments or formatting changed"}{size ? `, ${bytes(size)} to download` : ""}</span>
    {/if}
  </div>
  {#if !p.corrupt}
    <ul>
      {#each packChanges as item}
        <li><span class="sign">~</span><span class="weak">{item}</span></li>
      {/each}
      {#each p.adds as x}
        <li>
          <span class="sign add">+</span>
          <button class="link" onclick={() => show(x.mod.name)}>{x.mod.name}</button>
          <span class="meta">
            {#if x.mod.category}<span class="weak cat">{x.mod.category}</span>{/if}
            {#if x.mod.target === "game-root"}<span class="warnpill">Game folder</span>{/if}
            {#if x.mod.url}<span class="warnpill mono" title={x.mod.url}>URL: {x.mod.url.replace(/^https?:\/\//, "").split("/")[0]}</span>{/if}
            {#if x.mod.archive}<span class="weak mono">Archive: {x.mod.archive}</span>{/if}
            {#if x.mod.subdir}<span class="weak mono">Subdir: {x.mod.subdir}</span>{/if}
          </span>
          <span class="sz mono">{bytes(modSize(x.mod))}</span>
        </li>
      {/each}
      {#each p.removes as name}
        <li><span class="sign">−</span><span class="gone">{name}</span></li>
      {/each}
      {#each p.changes as c}
        <li><span class="sign">~</span><button class="link" onclick={() => show(c.name)}>{c.name}</button><span class="weak">{c.what}</span></li>
      {/each}
    </ul>
  {/if}
  <div class="foot">
    {#if a.state === "pending" && p.corrupt}
      <button class="btn small primary" onclick={setAside}>Set the saved proposal aside</button>
      <span class="weak hint">Moves the unreadable proposal file aside so you can use the pack again.</span>
    {:else if a.state === "pending" && !canAccept}
      <button class="btn small primary" onclick={() => decide(turn, false)}>Discard</button>
      <span class="weak hint">Discarding puts the recipe back as it was. Or ask Builder to fix it.</span>
    {:else if a.state === "pending"}
      <button class="btn small primary" onclick={() => decide(turn, true)}>Accept changes</button>
      <button class="btn small" onclick={() => decide(turn, false)}>Discard</button>
      <span class="weak hint">Accepting keeps the edit to the pack. Nothing downloads yet.</span>
    {:else if a.state === "accepted"}
      <span class="ok">Accepted.</span>
      {#if waiting}<span class="weak">Press Install at the top when you're ready.</span>{/if}
    {:else}
      <span class="weak">Discarded. The pack is unchanged.</span>
    {/if}
  </div>
</div>

<style>
  .card {
    margin: 4px 0 10px; border: 1px solid var(--line); border-radius: 7px;
    background: var(--bg); overflow: hidden;
  }
  .card.pending { border-color: var(--accent-dim); box-shadow: inset 3px 0 0 var(--accent); }
  .head { display: flex; flex-direction: column; gap: 2px; padding: 9px 12px 8px; font-size: 13px; }
  .card.pending .head { background: var(--accent-soft); border-bottom: 1px solid var(--line-soft); }
  .title { font: 600 15px var(--cond); color: var(--strong); }
  ul { list-style: none; margin: 0; padding: 6px 12px 8px; }
  li { display: grid; grid-template-columns: 16px auto 1fr auto; gap: 8px; align-items: baseline; padding: 3px 0; font-size: 13.5px; }
  .sign {
    display: inline-grid; place-items: center; width: 15px; height: 15px; border-radius: 3px;
    background: var(--raised); color: var(--weak); font-weight: 600; font-size: 12px; line-height: 1;
  }
  .sign.add { background: var(--accent-soft); color: var(--accent); }
  .link { border: 0; background: none; padding: 0; color: var(--strong); font-weight: 500; cursor: pointer; text-align: left; }
  .link:hover { color: var(--accent); text-decoration: underline; }
  .meta { display: flex; flex-wrap: wrap; align-items: baseline; gap: 6px; min-width: 0; font-size: 12px; }
  .cat { font-size: 12.5px; }
  .warnpill {
    padding: 0 5px; border-radius: 3px; font-size: 11px; line-height: 16px;
    background: var(--error-soft); border: 1px solid var(--error-border); color: var(--strong);
  }
  .gone { text-decoration: line-through; color: var(--weak); }
  .sz { color: var(--text); font-size: 12px; }
  .foot {
    display: flex; align-items: center; gap: 8px; flex-wrap: wrap;
    padding: 9px 12px 10px; border-top: 1px solid var(--line-soft); background: rgba(0, 0, 0, 0.12); font-size: 13px;
  }
  .hint { font-size: 12.5px; }
  .ok { color: var(--ok); font-weight: 500; }
  .bad { color: var(--accent); }
</style>
