<script>
  import { untrack } from "svelte";
  import { pack, listRows, selectMod, toggleEnabled } from "./state.svelte.js";
  import { bytes, modSize, plural } from "./format.js";
  import ModDetail from "./ModDetail.svelte";

  let filter = $state("");
  let collapsed = $state({});

  const rows = $derived(listRows());
  const q = $derived(filter.trim().toLowerCase());
  const shown = $derived(
    q ? rows.filter((r) => `${r.mod.name} ${r.mod.nexusName ?? ""} ${r.mod.category} ${r.mod.nexus ?? ""}`.toLowerCase().includes(q)) : rows,
  );

  // Contiguous runs of a category become a separator, like MO2's.
  const groups = $derived.by(() => {
    const out = [];
    let n = 0;
    for (const r of shown) {
      const cat = r.mod.category || "Other";
      let g = out[out.length - 1];
      if (!g || g.cat !== cat) out.push((g = { cat, key: `${cat}-${out.length}`, rows: [] }));
      g.rows.push({ ...r, index: ++n });
    }
    return out;
  });

  const mods = $derived(pack.mods.filter((m) => m.target !== "manual"));
  const active = $derived(mods.filter((m) => m.enabled));
  const total = $derived(active.reduce((s, m) => s + (modSize(m) || 0), 0));
  const stepsLeft = $derived(pack.mods.filter((m) => m.target === "manual" && m.status === "todo").length);
  const selected = $derived(rows.find((r) => r.mod.name === pack.selected));

  const statusText = {
    installed: "Installed",
    new: "Not installed",
    update: "Update",
    disabled: "Off",
    todo: "To do",
    done: "Done",
  };

  function source(m) {
    if (m.target === "manual") return { kind: "Step" };
    if (m.nexus) return { kind: "Nexus", id: m.nexus };
    return { kind: "File" };
  }

  // Keep the selected row in view, whoever selected it (keys, Builder, the summary).
  $effect(() => {
    const name = pack.selected;
    if (!name) return;
    untrack(() => {
      const g = groups.find((g) => g.rows.some((r) => r.mod.name === name));
      if (g && collapsed[g.key]) collapsed[g.key] = false;
    });
    queueMicrotask(() => document.querySelector(`[data-mod="${CSS.escape(name)}"]`)?.scrollIntoView({ block: "nearest" }));
  });

  function jump(test) {
    const r = rows.find(test);
    if (r) selectMod(r.mod.name);
  }

  function onkey(e) {
    if (!["ArrowDown", "ArrowUp"].includes(e.key)) return;
    const flat = groups.flatMap((g) => (collapsed[g.key] ? [] : g.rows));
    const i = flat.findIndex((r) => r.mod.name === pack.selected);
    const next = flat[Math.min(flat.length - 1, Math.max(0, i + (e.key === "ArrowDown" ? 1 : -1)))];
    if (next) {
      selectMod(next.mod.name);
    }
    e.preventDefault();
  }
</script>

<div class="toolbar">
  <input class="field filter" type="search" placeholder="Filter by name, category or Nexus ID" bind:value={filter} aria-label="Filter mods" />
  <div class="summary">
    <span>{plural(active.length, "mod")}</span>
    <span class="weak">{bytes(total)}</span>
    {#if stepsLeft}<button class="todo" onclick={() => jump((r) => r.mod.target === "manual" && r.mod.status === "todo")}>{plural(stepsLeft, "step")} to do</button>{/if}
    {#if pack.proposal}<button class="todo" onclick={() => jump((r) => r.change)}>Builder suggested changes</button>{/if}
  </div>
</div>

<div class="table" role="grid" aria-label="Mods in this pack" tabindex="0" onkeydown={onkey}>
  <div class="head" role="row">
    <span class="c-n">#</span><span class="c-on"></span><span class="c-name">Name</span>
    <span class="c-src">Source</span><span class="c-ver">Version</span><span class="c-size">Size</span><span class="c-st">Status</span>
  </div>

  {#each groups as g (g.key)}
    <button class="sep" onclick={() => (collapsed[g.key] = !collapsed[g.key])} aria-expanded={!collapsed[g.key]}>
      <svg class="tw" class:closed={collapsed[g.key]} width="9" height="9" viewBox="0 0 9 9"><path d="M1 2.5l3.5 3.5L8 2.5" fill="none" stroke="currentColor" stroke-width="1.5" /></svg>
      <span class="cat">{g.cat}</span>
      <span class="count">{g.rows.length}</span>
    </button>
    {#if !collapsed[g.key]}
      {#each g.rows as r (r.mod.name)}
        {@const m = r.mod}
        {@const src = source(m)}
        <div
          id="row-{r.index}"
          data-mod={r.mod.name}
          class="row"
          class:sel={pack.selected === m.name}
          class:off={!m.enabled}
          class:step={m.target === "manual"}
          class:add={r.change === "add"}
          class:remove={r.change === "remove"}
          class:change={r.change === "change"}
          role="row"
          aria-selected={pack.selected === m.name}
          tabindex="-1"
          onclick={() => selectMod(m.name)}
          onkeydown={() => {}}
        >
          <span class="c-n">{r.change === "add" ? "+" : r.index}</span>
          <span class="c-on">
            {#if m.target === "manual"}
              <span class="stepmark" class:done={m.status === "done"} title={m.status === "done" ? "Done" : "Manual step"}></span>
            {:else}
              <input type="checkbox" class="check" checked={m.enabled} disabled={!!r.change || !!pack.proposal} aria-label="Enable {m.name}" onclick={(e) => e.stopPropagation()} onchange={() => toggleEnabled(m)} />
            {/if}
          </span>
          <span class="c-name">
            <span class="nm">{m.name}</span>
            {#if m.target === "game-root"}<span class="tag">Game folder</span>{/if}
            {#if Object.keys(m.fomod || {}).length}<span class="tag">Installer choices</span>{/if}
          </span>
          <span class="c-src">
            {#if src.id}<span class="weak">Nexus</span> {src.id}{:else}<span class="weak">{src.kind}</span>{/if}
          </span>
          <span class="c-ver">{m.version ?? ""}</span>
          <span class="c-size">{bytes(modSize(m))}</span>
          <span class="c-st">
            {#if r.change === "add"}<span class="st pending">Suggested</span>
            {:else if r.change === "remove"}<span class="st pending">To remove</span>
            {:else}<span class="st {m.status}">{statusText[m.status] ?? m.status}</span>{/if}
          </span>
        </div>
      {/each}
    {/if}
  {:else}
    <p class="empty">Nothing matches “{filter}”.</p>
  {/each}
</div>

{#if selected}
  <ModDetail row={selected} />
{/if}

<style>
  .toolbar { display: flex; align-items: center; gap: 14px; padding: 10px 12px; flex: none; }
  .filter { width: 320px; max-width: 45%; }
  .summary { margin-left: auto; display: flex; gap: 14px; font-size: 13.5px; white-space: nowrap; overflow: hidden; }
  .todo { color: var(--amber); border: 0; background: none; padding: 0; cursor: pointer; }
  .todo:hover { text-decoration: underline; }

  .table { flex: 1; min-height: 120px; overflow: auto; border-top: 1px solid var(--line); outline: none; }
  .table:focus-visible { box-shadow: inset 0 0 0 1px var(--amber-dim); }
  .head, .row {
    display: grid;
    grid-template-columns: 42px 30px minmax(220px, 1fr) 120px 110px 76px 104px;
    align-items: center; padding-right: 10px;
  }
  .head {
    position: sticky; top: 0; z-index: 2; height: 30px;
    background: var(--raised); border-bottom: 1px solid var(--line);
    color: var(--weak); font: 500 13.5px var(--cond);
  }
  .row { height: 30px; border-bottom: 1px solid var(--line-soft); cursor: default; }
  .row:nth-of-type(even) { background: var(--row-alt); }
  .row:hover { background: var(--hover); }
  .row.sel { background: var(--select); }
  .row.sel .nm { color: var(--strong); }
  .c-n { text-align: right; padding-right: 10px; color: var(--weak); font-size: 12.5px; }
  .c-on { display: flex; justify-content: center; }
  .c-name { display: flex; align-items: center; gap: 8px; min-width: 0; padding-right: 10px; }
  .nm { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); }
  .c-src, .c-ver { font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; padding-right: 8px; }
  .c-size { font-size: 13px; text-align: right; padding-right: 16px; color: var(--text); }
  .head .c-size { color: var(--weak); }
  .tag { flex: none; font-size: 11.5px; padding: 0 5px; line-height: 17px; border: 1px solid var(--line); border-radius: 3px; color: var(--weak); }

  .st { font-size: 13px; display: inline-flex; align-items: center; gap: 6px; }
  .st::before { content: ""; width: 7px; height: 7px; border-radius: 2px; background: currentColor; }
  .st.installed, .st.done { color: var(--weak); }
  .st.installed::before { display: none; }
  .st.new, .st.update, .st.todo, .st.pending { color: var(--amber); }
  .st.disabled { color: var(--weak); }
  .st.disabled::before { background: none; border: 1px solid currentColor; }

  .row.off .nm, .row.off .c-src, .row.off .c-ver, .row.off .c-size { color: var(--weak); }
  .row.step .nm { font-style: italic; }
  .stepmark { width: 11px; height: 11px; border: 1.5px solid var(--amber); border-radius: 50%; }
  .stepmark.done { border-color: var(--weak); background: var(--weak); }

  .row.add { background: rgba(242, 169, 59, .07); box-shadow: inset 3px 0 0 var(--amber); }
  .row.add .c-n { color: var(--amber); font-weight: 600; }
  .row.add.sel { background: rgba(242, 169, 59, .16); }
  .row.remove .nm { text-decoration: line-through; color: var(--weak); }
  .row.remove { box-shadow: inset 3px 0 0 var(--amber); }

  .sep {
    display: flex; align-items: center; gap: 8px; width: 100%; height: 28px; padding: 0 12px 0 18px;
    background: var(--bg); border: 0; border-bottom: 1px solid var(--line); text-align: left; cursor: pointer;
    position: sticky; top: 30px; z-index: 1;
  }
  .sep:hover .cat { color: var(--strong); }
  .cat { font: 600 14px var(--cond); color: var(--text); }
  .count { font-size: 12.5px; color: var(--weak); }
  .tw { color: var(--weak); transition: transform .12s; }
  .tw.closed { transform: rotate(-90deg); }
  .empty { padding: 24px; color: var(--weak); }

  @media (max-width: 900px) {
    .head, .row { grid-template-columns: 36px 28px minmax(160px, 1fr) 0 0 70px 96px; }
    .c-src, .c-ver { visibility: hidden; }
  }
</style>
