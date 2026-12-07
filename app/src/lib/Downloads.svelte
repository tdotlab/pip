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
  <span class="weak mono">{bytes(total)}</span>
  <span class="grow"></span>
  <button class="btn small" onclick={() => openFolder("downloads")}>
    <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <path d="M2 4.5a1 1 0 011-1h3.4l1.2 1.5H13a1 1 0 011 1v6.5a1 1 0 01-1 1H3a1 1 0 01-1-1v-8z" />
    </svg>
    <span>Open folder</span>
  </button>
</div>

<div class="table">
  <div class="head"><span>File</span><span>For</span><span class="r">Version</span><span class="r">Size</span><span>State</span></div>
  {#each sorted as f, i (i)}
    <div class="row">
      <span class="nm">{f.name}</span>
      <span class="mod">{f.mod}</span>
      <span class="r weak mono">{f.version ?? ""}</span>
      <span class="r mono">{bytes(f.size)}</span>
      <span class="st" class:wait={!f.done}>
        <span class="sdot"></span>
        {#if f.done}Downloaded{:else if pack.installing?.phase === "download"}Downloading{:else}Waiting for Install{/if}
      </span>
    </div>
  {/each}
</div>

<style>
  .toolbar { display: flex; align-items: center; gap: 12px; padding: 10px 12px; font-size: 13.5px; }
  .grow { flex: 1; }
  .table { flex: 1; overflow: auto; border-top: 1px solid var(--line); }
  .head, .row { display: grid; grid-template-columns: minmax(180px, 1.6fr) minmax(120px, 1fr) 90px 78px 130px; gap: 0 12px; align-items: center; padding: 0 12px 0 14px; }
  @media (max-width: 900px) {
    .head, .row { grid-template-columns: minmax(160px, 1.6fr) minmax(100px, 1fr) 74px 120px; }
    .head span:nth-child(3), .row span:nth-child(3) { display: none; }
  }
  .head {
    position: sticky; top: 0; z-index: 2; height: 30px; background: var(--raised);
    border-bottom: 1px solid var(--line); color: var(--weak); font: 500 13px var(--cond);
  }
  .row { height: 29px; border-bottom: 1px solid var(--line-soft); font-size: 13px; transition: background 60ms ease; }
  .row:nth-child(odd) { background: var(--row-alt); }
  .row:hover { background: var(--hover); }
  .nm, .mod { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .nm { color: var(--strong); }
  .mod { color: var(--weak); }
  .r { text-align: right; }
  .head .r { font-family: var(--cond); font-size: 13px; }
  .st { display: inline-flex; align-items: center; gap: 6px; color: var(--weak); font-size: 12.5px; }
  .sdot { width: 6px; height: 6px; border-radius: 50%; background: var(--ok); }
  .st.wait { color: var(--accent); }
  .st.wait .sdot { background: var(--accent); }
</style>
