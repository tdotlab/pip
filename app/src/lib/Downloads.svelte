<script>
  import { pack, openFolder } from "./state.svelte.js";
  import { bytes, plural } from "./format.js";

  // One row per archive the pack uses, as its lock knows them. "done" means
  // the archive is in Mod Organizer's downloads folder at the expected size.
  const all = $derived(
    pack.mods
      .filter((m) => m.target !== "manual" && m.enabled)
      .flatMap((m) => m.files.map((f) => ({ mod: m.name, ...f, done: f.downloaded }))),
  );
  const files = $derived(all.filter((f) => f.done));
  const total = $derived(files.reduce((s, f) => s + (f.size || 0), 0));
  const sorted = $derived([...all.filter((f) => !f.done), ...files]);
</script>

<div class="toolbar">
  <span>{plural(files.length, "archive")} kept in Mod Organizer's downloads folder</span>
  <span class="weak">{bytes(total)}</span>
  <span class="grow"></span>
  <button class="btn small" onclick={() => openFolder("downloads")}>Open folder</button>
</div>

<div class="table">
  <div class="head"><span>File</span><span>For</span><span class="r">Version</span><span class="r">Size</span><span>State</span></div>
  {#each sorted as f, i (i)}
    <div class="row">
      <span class="nm">{f.name}</span>
      <span class="mod">{f.mod}</span>
      <span class="r weak">{f.version ?? ""}</span>
      <span class="r">{bytes(f.size)}</span>
      <span class="st" class:wait={!f.done}>
        {#if f.done}Downloaded{:else if pack.installing?.phase === "download"}Downloading{:else}Waiting for Install{/if}
      </span>
    </div>
  {/each}
</div>

<style>
  .toolbar { display: flex; align-items: center; gap: 12px; padding: 10px 12px; font-size: 13.5px; }
  .grow { flex: 1; }
  .table { flex: 1; overflow: auto; border-top: 1px solid var(--line); }
  .head, .row { display: grid; grid-template-columns: minmax(240px, 1.6fr) minmax(160px, 1fr) 110px 86px 150px; gap: 0 12px; align-items: center; padding: 0 12px 0 14px; }
  .head { position: sticky; top: 0; height: 30px; background: var(--raised); border-bottom: 1px solid var(--line); color: var(--weak); font: 500 13.5px var(--cond); }
  .row { height: 28px; border-bottom: 1px solid var(--line-soft); font-size: 13.5px; }
  .row:nth-child(odd) { background: var(--row-alt); }
  .nm, .mod { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mod { color: var(--weak); }
  .r { text-align: right; }
  .st { color: var(--weak); font-size: 13px; }
  .st.wait { color: var(--amber); }
</style>
