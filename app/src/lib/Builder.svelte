<script>
  import { tick } from "svelte";
  import { app, builder, openThread, newThread, send, stop, signIn, cancelSignIn, remember } from "./state.svelte.js";
  import { effortLabel, until } from "./format.js";
  import Menu from "./Menu.svelte";
  import Turn from "./Turn.svelte";

  let draft = $state("");
  let scroller = $state();
  let input = $state();
  let stick = true;

  const model = $derived(builder.models.find((m) => m.id === builder.model));
  const thread = $derived(builder.threads.find((t) => t.id === builder.threadId));
  const limit = $derived(builder.limits?.primary);

  const threadItems = $derived([
    { label: "New chat", onselect: newThread },
    { separator: true },
    { heading: "Earlier" },
    ...builder.threads.map((t) => ({ label: t.preview || "Untitled chat", checked: t.id === builder.threadId, onselect: () => openThread(t.id) })),
  ]);

  const modelItems = $derived(
    builder.models.map((m) => ({
      label: m.displayName,
      hint: m.description,
      checked: m.id === builder.model,
      onselect: () => {
        builder.model = m.id;
        remember();
      },
    })),
  );

  const effortItems = $derived(
    (model?.supportedReasoningEfforts ?? []).map((e) => ({
      label: effortLabel[e.reasoningEffort] ?? e.reasoningEffort,
      hint: e.description,
      checked: e.reasoningEffort === builder.effort,
      onselect: () => {
        builder.effort = e.reasoningEffort;
        remember();
      },
    })),
  );

  const suggestions = [
    "Check my list for problems",
    "Add weather and texture mods that run well on a GTX 1060",
    "Explain what each patcher step does and whether I need it",
  ];

  // Follow new output while the reader is at the bottom.
  $effect(() => {
    JSON.stringify(builder.turns);
    if (stick && scroller) tick().then(() => (scroller.scrollTop = scroller.scrollHeight));
  });

  function onscroll() {
    stick = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
  }

  function submit(text = draft) {
    if (!text.trim() || builder.working) return;
    send(text);
    draft = "";
    stick = true;
    tick().then(resize);
  }

  function onkey(e) {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      submit();
    }
  }

  function resize() {
    if (!input) return;
    input.style.height = "auto";
    input.style.height = Math.min(input.scrollHeight, 200) + "px";
  }
</script>

<div class="panel">
  <header class="bar">
    <h2>Builder</h2>
    {#if builder.account}
      <Menu items={threadItems} class="btn quiet small thread" width={300}>
        {#snippet button()}<span class="tname">{thread?.preview || "New chat"}</span>{/snippet}
      </Menu>
    {/if}
    <button class="btn quiet small hide" onclick={() => (app.builderOpen = false)} title="Hide Builder">Hide</button>
  </header>

  {#if !builder.ready}
    <div class="center weak">Starting Codex…</div>
  {:else if !builder.connected}
    <div class="signin">
      <p class="lead">Builder runs on Codex, and Pip couldn't start it.</p>
      {#if !builder.codexVersion}
        <p>Install the Codex app or the Codex command line, then restart Pip.</p>
      {:else}
        <p class="weak">{builder.error}</p>
      {/if}
      <p class="weak fine">You can build and install lists without Builder.</p>
    </div>
  {:else if !builder.account}
    <div class="signin">
      <p class="lead">Builder searches Nexus, reads mod pages and the Viva New Vegas guide, and drafts changes to your list.</p>
      <p>You decide what goes in. Nothing is downloaded or installed until you press Install.</p>
      <p>It runs on Codex, using your ChatGPT plan.</p>
      {#if builder.signingIn}
        <div class="waiting">
          <span class="pulse"></span>
          <span>Finish signing in in your browser.</span>
          <button class="btn small quiet" onclick={cancelSignIn}>Cancel</button>
        </div>
      {:else}
        <button class="btn primary big" onclick={signIn}>Sign in with ChatGPT</button>
      {/if}
      <p class="weak fine">Pip opens your browser for this and never sees your password. You can build and install lists without Builder.</p>
    </div>
  {:else}
    <div class="log" bind:this={scroller} {onscroll}>
      {#if !builder.turns.length}
        <div class="empty">
          <p class="weak">Builder works on <span class="strong">this pack</span> and can see your Mod Organizer setup. Ask for something, or start with one of these:</p>
          {#each suggestions as s}
            <button class="suggest" onclick={() => submit(s)}>{s}</button>
          {/each}
        </div>
      {:else}
        {#each builder.turns as turn (turn.id)}
          <Turn {turn} />
        {/each}
      {/if}
    </div>

    <form class="composer" onsubmit={(e) => (e.preventDefault(), submit())}>
      <textarea
        bind:this={input}
        bind:value={draft}
        oninput={resize}
        onkeydown={onkey}
        rows="2"
        placeholder={builder.working ? "Builder is working. You can stop it below." : "Ask for mods, a fix, or a whole list"}
        aria-label="Message to Builder"
      ></textarea>
      <div class="row">
        <Menu items={modelItems} up class="btn quiet small pick" width={260} title="Model">
          {#snippet button()}{model?.displayName ?? builder.model}{/snippet}
        </Menu>
        <Menu items={effortItems} up class="btn quiet small pick" width={260} title="How long Builder thinks before answering">
          {#snippet button()}{effortLabel[builder.effort] ?? builder.effort}{/snippet}
        </Menu>
        <span class="grow"></span>
        {#if limit}
          <span class="limit" title="Resets in {until(limit.resetsAt)}. Weekly: {builder.limits.secondary?.usedPercent ?? 0}% used.">
            <span class="meter"><span style:width="{limit.usedPercent}%"></span></span>
            {limit.usedPercent}% of 5-hour limit
          </span>
        {/if}
        {#if builder.working}
          <button type="button" class="btn small send" onclick={stop}>Stop</button>
        {:else}
          <button type="submit" class="btn small primary send" disabled={!draft.trim()}>Send</button>
        {/if}
      </div>
    </form>
  {/if}
</div>

<style>
  .panel { height: 100%; display: flex; flex-direction: column; min-height: 0; }
  .bar { display: flex; align-items: center; gap: 6px; height: 39px; padding: 0 8px 0 14px; border-bottom: 1px solid var(--line); flex: none; }
  h2 { margin: 0 6px 0 0; font: 600 16px var(--cond); color: var(--strong); }
  .bar :global(.thread) { max-width: 230px; color: var(--weak); }
  .bar :global(.thread:hover) { color: var(--strong); }
  .tname { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hide { margin-left: auto; color: var(--weak); }

  .center { margin: auto; }
  .signin { padding: 28px 22px; display: flex; flex-direction: column; align-items: flex-start; gap: 0; max-width: 46ch; }
  .signin p { margin: 0 0 10px; }
  .signin .lead { color: var(--strong); font-size: 15.5px; line-height: 1.45; }
  .big { height: 36px; padding: 0 16px; margin-top: 8px; font-size: 15px; }
  .fine { font-size: 12.5px; margin-top: 18px !important; }
  .waiting { display: flex; align-items: center; gap: 10px; margin-top: 8px; color: var(--strong); }
  .pulse { width: 8px; height: 8px; border-radius: 50%; background: var(--amber); animation: pulse 1.2s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: .25; } }

  .log { flex: 1; min-height: 0; overflow-y: auto; padding: 14px 14px 8px; }
  .empty { padding: 8px 2px; display: flex; flex-direction: column; align-items: flex-start; gap: 6px; }
  .empty p { margin: 0 0 6px; }
  .suggest {
    text-align: left; padding: 8px 10px; width: 100%;
    background: none; border: 1px solid var(--line); border-radius: var(--r); color: var(--text); cursor: pointer;
  }
  .suggest:hover { border-color: #5a544d; color: var(--strong); background: var(--hover); }

  .composer { flex: none; margin: 0 10px 10px; background: var(--well); border: 1px solid var(--line); border-radius: 6px; }
  .composer:focus-within { border-color: #5a544d; }
  textarea {
    display: block; width: 100%; resize: none; border: 0; outline: none; background: none;
    padding: 10px 12px 4px; color: var(--strong); line-height: 1.45; max-height: 200px;
  }
  textarea::placeholder { color: var(--weak); }
  .row { display: flex; align-items: center; gap: 2px; padding: 4px 6px 6px; }
  .row :global(.pick) { color: var(--text); font-weight: 500; padding: 0 7px; }
  .grow { flex: 1; }
  .limit { margin-right: 8px; display: flex; align-items: center; gap: 6px; color: var(--weak); font-size: 12px; white-space: nowrap; }
  .meter { width: 34px; height: 4px; background: var(--line); border-radius: 2px; overflow: hidden; }
  .meter span { display: block; height: 100%; background: var(--weak); }
  .send { min-width: 58px; justify-content: center; }
  @media (max-width: 1250px) { .limit { font-size: 0; gap: 0; } }
</style>
