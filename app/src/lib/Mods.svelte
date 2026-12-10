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
  <div class="filterbox">
    <svg class="sicon" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true">
      <circle cx="7" cy="7" r="4.5" />
      <path d="M10.5 10.5L13.5 13.5" />
    </svg>
    <input class="field filter" type="text" placeholder="Filter by name, category or Nexus ID" bind:value={filter} aria-label="Filter mods" />
    {#if filter}
      <button type="button" class="clearbtn" aria-label="Clear filter" onclick={() => (filter = "")}>
        <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round">
          <path d="M2.5 2.5l7 7M9.5 2.5l-7 7" />
        </svg>
      </button>
    {/if}
  </div>
  <div class="summary">
    <span class="stat">{plural(active.length, "mod")}</span>
    <span class="weak mono stat-sz">{bytes(total)}</span>
    {#if stepsLeft}
      <button class="pill" onclick={() => jump((r) => r.mod.target === "manual" && r.mod.status === "todo")}>{plural(stepsLeft, "step")} to do</button>
    {/if}
    {#if pack.proposal}
      <button class="pill" onclick={() => jump((r) => r.change)}>Builder suggested changes</button>
    {/if}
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
      <span class="count mono">{g.rows.length}</span>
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
          <span class="c-n mono">{r.change === "add" ? "+" : r.index}</span>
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
            {#if src.id}<span class="weak">Nexus</span> <span class="mono">{src.id}</span>{:else}<span class="weak">{src.kind}</span>{/if}
          </span>
          <span class="c-ver mono">{m.version ?? ""}</span>
          <span class="c-size mono">{bytes(modSize(m))}</span>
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
  .toolbar { display: flex; align-items: center; gap: 14px; padding: 9px 12px; flex: none; }
  .filterbox { position: relative; width: 320px; max-width: 45%; display: flex; align-items: center; }
  .sicon { position: absolute; left: 10px; color: var(--weak); pointer-events: none; }
  .filter { width: 100%; padding-left: 30px; padding-right: 26px; }
  .clearbtn {
    position: absolute; right: 5px; display: grid; place-items: center;
    width: 20px; height: 20px; border: 0; border-radius: 3px;
    background: transparent; color: var(--weak); cursor: pointer;
  }
  .clearbtn:hover { background: var(--hover); color: var(--strong); }

  .summary { margin-left: auto; display: flex; align-items: center; gap: 12px; font-size: 13.5px; white-space: nowrap; overflow: hidden; }
  .stat { color: var(--text); }
  .stat-sz { font-size: 12.5px; }
  .pill {
    padding: 2px 9px; border-radius: 999px; cursor: pointer; font-size: 12.5px; font-weight: 500;
    display: inline-flex; align-items: center; gap: 6px;
    background: var(--raised); border: 1px solid var(--line); color: var(--strong);
    transition: background 120ms ease, border-color 120ms ease;
  }
  .pill::before { content: ""; width: 6px; height: 6px; border-radius: 50%; background: var(--accent); }
  .pill:hover { background: var(--raised-hi); border-color: var(--line-hi); }

  .table { flex: 1; min-height: 120px; overflow: auto; border-top: 1px solid var(--line); outline: none; }
  .table:focus-visible { box-shadow: inset 0 0 0 1px var(--line-hi); }
  .head, .row {
    display: grid;
    grid-template-columns: 44px 30px minmax(220px, 1fr) 124px 110px 78px 108px;
    align-items: center; padding-right: 10px;
  }
  .head {
    position: sticky; top: 0; z-index: 2; height: 30px;
    background: var(--raised); border-bottom: 1px solid var(--line);
    color: var(--weak); font: 500 13px var(--cond); letter-spacing: 0.01em;
  }
  .row { height: 30px; cursor: default; transition: background 60ms ease; }
  .row:nth-of-type(even) { background: var(--row-alt); }
  .row:hover { background: var(--hover); }
  .row.sel { background: var(--select); box-shadow: inset 2px 0 0 var(--text); }
  .row.sel .nm { color: var(--strong); }

  .c-n { text-align: right; padding-right: 10px; color: var(--weak); font-size: 12px; }
  .c-on { display: flex; justify-content: center; }
  .c-name { display: flex; align-items: center; gap: 7px; min-width: 0; padding-right: 10px; }
  .nm { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); }
  .c-src, .c-ver { font-size: 12.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; padding-right: 8px; }
  .c-size { font-size: 12.5px; text-align: right; padding-right: 16px; color: var(--text); }
  .head .c-size, .head .c-ver { font-family: var(--cond); font-size: 13px; color: var(--weak); }

  .tag {
    flex: none; font-size: 11px; padding: 0 6px; line-height: 17px;
    background: var(--side); border: 1px solid var(--line); border-radius: 3px; color: var(--weak);
  }

  .st { font-size: 12.5px; display: inline-flex; align-items: center; gap: 6px; }
  .st::before { content: ""; width: 6px; height: 6px; border-radius: 50%; background: currentColor; }
  .st.installed, .st.done { color: var(--weak); }
  .st.installed::before { display: none; }
  .st.new, .st.update, .st.todo, .st.pending { color: var(--accent); }
  .st.disabled { color: var(--weak); }
  .st.disabled::before { background: none; border: 1px solid currentColor; }

  .row.off .nm, .row.off .c-src, .row.off .c-ver, .row.off .c-size { color: var(--weak); }
  .row.step .nm { font-style: italic; }
  .stepmark { width: 11px; height: 11px; border: 1.5px solid var(--accent); border-radius: 50%; }
  .stepmark.done { border-color: var(--weak); background: var(--weak); }

  .row.add { background: var(--accent-soft); box-shadow: inset 3px 0 0 var(--accent); }
  .row.add .c-n { color: var(--accent); font-weight: 600; }
  .row.add.sel { background: var(--accent-dim); }
  .row.remove .nm { text-decoration: line-through; color: var(--weak); }
  .row.remove { box-shadow: inset 3px 0 0 var(--accent); }
  .row.change { box-shadow: inset 3px 0 0 var(--accent); }

  .sep {
    display: flex; align-items: center; gap: 9px; width: 100%; height: 32px; padding: 0 20px 0 16px;
    background: var(--bg); border: 0; border-bottom: 1px solid var(--line); text-align: left; cursor: pointer;
    position: sticky; top: 30px; z-index: 1;
  }
  .sep:hover .cat { color: var(--strong); }
  .sep::after { content: ""; order: 2; flex: 1; height: 1px; background: var(--line-hi); }
  .cat { font: 600 15px var(--cond); color: var(--strong); letter-spacing: 0.02em; }
  .count { order: 3; font-size: 11.5px; color: var(--weak); }
  .tw { color: var(--weak); transition: transform 120ms ease; }
  .tw.closed { transform: rotate(-90deg); }
  .empty { padding: 24px; color: var(--weak); }

  @media (max-width: 900px) {
    .head, .row { grid-template-columns: 36px 28px minmax(140px, 1fr) 70px 96px; }
    .c-src, .c-ver { display: none; }
  }
</style>
