<script>
  import { onMount } from "svelte";
  import { app, pack, refreshPlugins, fixLoadOrder } from "./state.svelte.js";
  import { ago } from "./format.js";

  let error = $state(null);
  let sel = $state(null);
  const data = $derived(app.plugins);
  const checking = $derived(app.checking);

  async function check() {
    error = await refreshPlugins();
  }

  onMount(check);

  const active = $derived(data?.plugins.filter((p) => p.active).length ?? 0);
  const selected = $derived(data?.plugins.find((p) => p.name === sel));
  const hex = (i) => i.toString(16).toUpperCase().padStart(2, "0");
</script>

{#if error}
  <div class="banner bad">
    <span class="mark"></span>
    <div class="msg"><strong>Couldn't read the load order.</strong> <span class="weak">{error}</span></div>
    <button class="btn small" onclick={check} disabled={checking}>{checking ? "Checking…" : "Try again"}</button>
  </div>
{:else if data}
  <div class="banner" class:bad={data.problems.length}>
    <span class="mark"></span>
    <div class="msg">
      {#if data.problems.length}
        <strong>{data.problems.length === 1 ? "1 problem" : `${data.problems.length} problems`} in profile {data.profile}.</strong>
        <ul class="problems">{#each data.problems as line}<li>{line}</li>{/each}</ul>
      {:else}
        <strong>Every plugin has its masters, in a working order.</strong>
        <span class="weak">{active} plugins active in profile {data.profile}. Checked {ago(data.checkedAt)}.</span>
      {/if}
      {#each data.warnings as w}<span class="weak warn">{w}</span>{/each}
    </div>
    <div class="acts">
      {#if data.fixable}
        <button class="btn small primary" onclick={fixLoadOrder} disabled={checking || !!pack.installing} title="Put masters where they belong. Installs nothing.">Fix load order</button>
      {/if}
      <button class="btn small" onclick={check} disabled={checking}>{checking ? "Checking…" : "Check again"}</button>
    </div>
  </div>

  <div class="table" role="grid" aria-label="Load order">
    <div class="head" role="row">
      <span class="c-i">Index</span><span class="c-on"></span><span>Plugin</span><span>From</span><span class="c-m">Masters</span>
    </div>
    {#each data.plugins as p (p.name)}
      <div class="row" class:sel={sel === p.name} role="row" aria-selected={sel === p.name} tabindex="-1" onclick={() => (sel = p.name)} onkeydown={() => {}}>
        <span class="c-i">{p.index == null ? "" : hex(p.index)}</span>
        <span class="c-on"><input type="checkbox" class="check" checked={p.active} aria-label="Active" disabled title="Tick plugins in Mod Organizer" /></span>
        <span class="nm" class:master={p.master} class:off={!p.active}>{p.name}</span>
        <span class="from" class:base={p.from === "Game"}>{p.from === "Game" ? "Base game" : p.from}</span>
        <span class="c-m">{p.masters.length || ""}</span>
      </div>
    {/each}
  </div>

  {#if selected}
    <div class="detail">
      <h2>{selected.name}</h2>
      <p class="weak">{selected.master ? "Master file" : "Plugin"} from {selected.from === "Game" ? "the base game" : selected.from}{selected.active ? "" : ", not active"}</p>
      {#if selected.masters.length}
        <h3>Needs these to load first</h3>
        <ul>{#each selected.masters as m}<li><span class="okmark"></span>{m}</li>{/each}</ul>
      {:else}
        <p>Needs nothing else.</p>
      {/if}
    </div>
  {/if}
{/if}

<style>
  .banner { display: flex; align-items: center; gap: 12px; margin: 10px 12px; padding: 10px 12px; border: 1px solid var(--line); border-radius: 6px; background: var(--side); }
  .mark { width: 10px; height: 10px; border-radius: 3px; background: var(--ok); flex: none; }
  .banner.bad .mark { background: var(--error); }
  .msg { display: flex; flex-wrap: wrap; gap: 4px 10px; align-items: baseline; }
  .msg strong { color: var(--strong); font-weight: 500; }
  .banner > .btn, .acts { margin-left: auto; }
  .acts { display: flex; gap: 6px; flex: none; }

  .table { flex: 1; overflow: auto; border-top: 1px solid var(--line); }
  .head, .row { display: grid; grid-template-columns: 58px 30px minmax(220px, 1.4fr) minmax(160px, 1fr) 80px; align-items: center; padding-right: 12px; }
  .head { position: sticky; top: 0; height: 30px; background: var(--raised); border-bottom: 1px solid var(--line); color: var(--weak); font: 500 13.5px var(--cond); }
  .row { height: 28px; border-bottom: 1px solid var(--line-soft); }
  .row:nth-child(odd) { background: var(--row-alt); }
  .row:hover { background: var(--hover); }
  .row.sel { background: var(--select); }
  .c-i { padding-left: 14px; color: var(--weak); font-size: 12.5px; }
  .c-on { display: flex; justify-content: center; }
  .c-m { text-align: right; color: var(--weak); font-size: 13px; }
  .nm { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .nm.master { color: var(--strong); }
  .nm.off { color: var(--weak); }
  .problems { list-style: none; margin: 2px 0 0; padding: 0; columns: 1; width: 100%; }
  .problems li { padding: 1px 0; color: var(--text); }
  .warn { width: 100%; }
  .from { color: var(--text); font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .from.base { color: var(--weak); }
  .detail { flex: none; height: 200px; overflow: auto; padding: 12px 16px; border-top: 1px solid var(--line); background: var(--side); }
  h2 { margin: 0; font: 600 20px var(--cond); color: var(--strong); }
  h3 { margin: 10px 0 4px; font: 500 13.5px var(--cond); color: var(--weak); }
  p { margin: 2px 0; }
  ul { list-style: none; margin: 0; padding: 0; columns: 2; }
  li { display: flex; align-items: center; gap: 8px; padding: 1px 0; font-size: 13.5px; }
  .okmark { width: 7px; height: 7px; border-radius: 2px; background: var(--ok); }
</style>
