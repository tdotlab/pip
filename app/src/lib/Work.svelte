<script>
  import { duration, plural } from "./format.js";

  // One box per turn for everything Builder did before and around its reply.
  let { items, live, startedAt, completedAt } = $props();

  let open = $state(false);
  let outputs = $state({});
  let now = $state(Date.now());

  $effect(() => {
    if (!live) return;
    const t = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(t);
  });

  // What a tool is doing while it runs; the back end sends the finished label.
  const RUNNING = {
    read_recipe: "Reading the recipe",
    edit_recipe: "Editing the recipe",
    write_recipe: "Rewriting the recipe",
    search_nexus: "Searching Nexus",
    mod_info: "Looking up a mod",
    check_setup: "Checking the MO2 setup",
    list_downloads: "Listing MO2's downloads",
    installer_options: "Reading an installer",
    fetch_page: "Reading a page",
  };
  const label = (c) => c.label || RUNNING[c.tool] || `Running ${c.tool}`;

  const calls = $derived(items.filter((i) => i.type === "toolCall"));
  const searches = $derived(items.filter((i) => i.type === "webSearch"));
  const edits = $derived(calls.filter((c) => c.edits).length);
  const failed = $derived(calls.filter((c) => c.status === "failed").length);

  const counts = $derived(
    [
      calls.length - edits && plural(calls.length - edits, "tool call"),
      searches.length && plural(searches.length, "web search", "web searches"),
      edits && plural(edits, "edit"),
    ]
      .filter(Boolean)
      .join(", "),
  );

  const running = $derived(items.findLast((i) => i.type === "toolCall" && i.status === "inProgress"));
</script>

<div class="work" class:live>
  <button class="sum" onclick={() => (open = !open)} aria-expanded={open}>
    <svg class="tw" class:closed={!open} width="9" height="9" viewBox="0 0 9 9"><path d="M1 2.5l3.5 3.5L8 2.5" fill="none" stroke="currentColor" stroke-width="1.5" /></svg>
    {#if live}
      <span class="dot"></span>
      <span class="now">{running ? label(running) : "Thinking"}</span>
      <span class="time mono">{duration(now - startedAt)}</span>
    {:else}
      <span class="done">Worked for {duration((completedAt ?? Date.now()) - startedAt)}</span>
      {#if counts}<span class="counts">{counts}</span>{/if}
      {#if failed}<span class="bad">{failed} failed</span>{/if}
    {/if}
  </button>

  {#if open}
    <ol class="steps">
      {#each items as it (it.id)}
        <li class="step {it.type}">
          {#if it.type === "reasoning"}
            <p class="thought">{it.summary?.join(" ") || "Thinking"}</p>
          {:else if it.type === "webSearch"}
            <div class="line"><span class="kind">Searched the web</span><span class="q">{it.query}</span></div>
          {:else if it.type === "toolCall"}
            <button class="line cmd" onclick={() => (outputs[it.id] = !outputs[it.id])} aria-expanded={!!outputs[it.id]} disabled={!it.output}>
              <span class="state {it.status}" title={it.status === "failed" ? "Failed" : it.status === "completed" ? "Finished" : "Running"}></span>
              <span class="c" class:edit={it.edits}>{label(it)}</span>
            </button>
            {#if outputs[it.id] && it.output}
              <pre class="out">{it.output}</pre>
            {/if}
          {/if}
        </li>
      {/each}
    </ol>
  {/if}
</div>

<style>
  .work {
    margin: 0 0 10px; border: 1px solid var(--line); border-radius: 6px;
    background: var(--bg);
  }
  .work.live { border-color: var(--accent-dim); }
  .sum {
    display: flex; align-items: center; gap: 8px; width: 100%; min-height: 32px; padding: 5px 10px;
    border: 0; background: none; text-align: left; cursor: pointer; color: var(--weak); font-size: 13px;
  }
  .sum:hover { color: var(--text); }
  .tw { flex: none; transition: transform 120ms ease; }
  .tw.closed { transform: rotate(-90deg); }
  .done { color: var(--text); font-weight: 500; }
  .counts { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .bad { color: var(--error); }
  .now { color: var(--strong); min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .time { margin-left: auto; font-size: 12px; }
  .dot { width: 7px; height: 7px; flex: none; border-radius: 50%; background: var(--accent); animation: pulse 1.1s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: 0.25; } }

  .steps { list-style: none; margin: 0; padding: 4px 10px 8px 27px; border-top: 1px solid var(--line-soft); }
  .step { padding: 4px 0; font-size: 13px; }
  .thought { margin: 0; color: var(--weak); font-style: italic; line-height: 1.45; }
  .line { display: flex; align-items: baseline; gap: 8px; min-width: 0; width: 100%; }
  .kind { color: var(--text); flex: none; }
  .q { color: var(--weak); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .cmd { border: 0; background: none; padding: 0; text-align: left; cursor: pointer; color: inherit; align-items: center; }
  .c { color: var(--strong); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .c.edit { color: var(--accent); }
  .cmd:disabled { cursor: default; }
  .cmd:hover:not(:disabled) .c { color: var(--accent); }
  .state { width: 6px; height: 6px; border-radius: 50%; flex: none; background: var(--ok); }
  .state.failed { background: var(--error); }
  .state.inProgress { background: var(--accent); animation: pulse 1.1s ease-in-out infinite; }
  .out {
    margin: 6px 0 4px 14px; padding: 8px 10px; max-height: 220px; overflow: auto;
    background: var(--well); border: 1px solid var(--line-soft); border-radius: 5px;
    font: 11.5px/1.5 var(--mono); color: var(--text); white-space: pre-wrap; overflow-wrap: anywhere;
  }
</style>
