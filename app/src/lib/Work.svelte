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

  const commands = $derived(items.filter((i) => i.type === "commandExecution"));
  const searches = $derived(items.filter((i) => i.type === "webSearch"));
  const edits = $derived(items.filter((i) => i.type === "fileChange"));
  const tools = $derived(items.filter((i) => i.type === "mcpToolCall"));
  const failed = $derived(commands.filter((c) => c.status === "failed").length);

  const counts = $derived(
    [
      commands.length && plural(commands.length, "command"),
      searches.length && plural(searches.length, "web search", "web searches"),
      tools.length && plural(tools.length, "tool call"),
      edits.length && plural(edits.length, "edit"),
    ]
      .filter(Boolean)
      .join(", "),
  );

  const current = $derived.by(() => {
    const last = items[items.length - 1];
    if (!last) return "Thinking";
    if (last.type === "commandExecution" && last.status === "inProgress") return null;
    if (last.type === "reasoning") return "Thinking";
    return "Thinking";
  });
  const running = $derived(items.findLast((i) => i.type === "commandExecution" && i.status === "inProgress"));

  // Codex wraps each command in a shell call, e.g. "C:\...\pwsh.exe" -Command '...'. Show only the inner command.
  const wrapper = /^(?:"[^"]*?(?:pwsh|powershell|bash|cmd)(?:\.exe)?"|\S*?(?:pwsh|powershell|bash|cmd)(?:\.exe)?)\s+(?:-NoProfile\s+)?(?:-Command|-lc|-c|\/c)\s+/i;

  function name(cmd) {
    const inner = cmd.replace(wrapper, "");
    if (inner === cmd) return cmd;
    const m = inner.match(/^'([\s\S]*)'$/);
    if (m) return m[1].replaceAll("''", "'");
    return inner.replace(/^"([\s\S]*)"$/, "$1");
  }

  function editLabel(e) {
    const path = e.changes?.[0]?.path ?? "a file";
    if (e.status === "declined") return `Edit to ${path} discarded`;
    if (e.status === "completed") return `Edited ${path}`;
    return `Wants to edit ${path}`;
  }
</script>

<div class="work" class:live>
  <button class="sum" onclick={() => (open = !open)} aria-expanded={open}>
    <svg class="tw" class:closed={!open} width="9" height="9" viewBox="0 0 9 9"><path d="M1 2.5l3.5 3.5L8 2.5" fill="none" stroke="currentColor" stroke-width="1.5" /></svg>
    {#if live}
      <span class="dot"></span>
      {#if running}
        <span class="now">Running <code>{name(running.command)}</code></span>
      {:else}
        <span class="now">{current}</span>
      {/if}
      <span class="time">{duration(now - startedAt)}</span>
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
          {:else if it.type === "commandExecution"}
            <button class="line cmd" onclick={() => (outputs[it.id] = !outputs[it.id])} aria-expanded={!!outputs[it.id]}>
              <span class="state {it.status}" title={it.status === "failed" ? `Exit code ${it.exitCode}` : it.status === "completed" ? "Finished" : "Running"}></span>
              <code class="c">{name(it.command)}</code>
              {#if it.durationMs != null}<span class="ms">{duration(it.durationMs)}</span>{/if}
            </button>
            {#if outputs[it.id]}
              <pre class="out">{it.aggregatedOutput || "(no output)"}</pre>
            {/if}
          {:else if it.type === "fileChange"}
            <div class="line"><span class="kind">{editLabel(it)}</span></div>
          {:else if it.type === "mcpToolCall"}
            <div class="line"><span class="kind">Used {it.tool}</span><span class="q">{it.server}</span></div>
          {/if}
        </li>
      {/each}
    </ol>
  {/if}
</div>

<style>
  .work { margin: 0 0 10px; border: 1px solid var(--line-soft); border-radius: 6px; background: rgba(0, 0, 0, .12); }
  .sum {
    display: flex; align-items: center; gap: 8px; width: 100%; min-height: 32px; padding: 5px 10px;
    border: 0; background: none; text-align: left; cursor: pointer; color: var(--weak); font-size: 13px;
  }
  .sum:hover { color: var(--text); }
  .tw { flex: none; transition: transform .12s; }
  .tw.closed { transform: rotate(-90deg); }
  .done { color: var(--text); }
  .counts { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .bad { color: var(--error); }
  .now { color: var(--strong); min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .now code { color: var(--strong); }
  .time { margin-left: auto; }
  .dot { width: 7px; height: 7px; flex: none; border-radius: 50%; background: var(--amber); animation: pulse 1.1s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: .25; } }

  .steps { list-style: none; margin: 0; padding: 2px 10px 8px 27px; border-top: 1px solid var(--line-soft); }
  .step { padding: 4px 0; font-size: 13px; }
  .thought { margin: 0; color: var(--weak); font-style: italic; line-height: 1.45; }
  .line { display: flex; align-items: baseline; gap: 8px; min-width: 0; width: 100%; }
  .kind { color: var(--text); flex: none; }
  .q { color: var(--weak); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .cmd { border: 0; background: none; padding: 0; text-align: left; cursor: pointer; color: inherit; align-items: center; }
  .c { color: var(--strong); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 12px; }
  .cmd:hover .c { color: var(--amber); }
  .ms { margin-left: auto; color: var(--weak); flex: none; }
  .state { width: 7px; height: 7px; border-radius: 2px; flex: none; background: var(--ok); }
  .state.failed { background: var(--error); }
  .state.inProgress { background: var(--amber); animation: pulse 1.1s ease-in-out infinite; }
  .out {
    margin: 6px 0 4px 15px; padding: 8px 10px; max-height: 220px; overflow: auto;
    background: var(--well); border: 1px solid var(--line-soft); border-radius: 4px;
    font: 11.5px/1.5 var(--mono); color: var(--text); white-space: pre;
  }
</style>
