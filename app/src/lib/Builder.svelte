<script>
  import { tick } from "svelte";
  import { app, pack, builder, findPendingTurn, openThread, newThread, send, stop, signIn, cancelSignIn, signOut, welcomeSeen, remember, retryModels, EFFORTS, USAGE_URL } from "./state.svelte.js";
  import { openUrl } from "./backend.js";
  import { effortLabel, maskEmail } from "./format.js";
  import Menu from "./Menu.svelte";
  import Proposal from "./Proposal.svelte";
  import Turn from "./Turn.svelte";

  let draft = $state("");
  let copied = $state(false);

  async function copyLink() {
    try {
      await navigator.clipboard.writeText(builder.signingIn);
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch (e) {
      app.error = `Couldn't copy the link: ${e?.message ?? e}`;
    }
  }
  let scroller = $state();
  let input = $state();
  let stick = true;

  const model = $derived(builder.models.find((m) => m.id === builder.model));
  const thread = $derived(builder.threads.find((t) => t.id === builder.threadId));
  const ready = $derived(builder.auth === "signedIn");

  const threadItems = $derived([
    { label: "New chat", onselect: newThread },
    { separator: true },
    { heading: "Earlier" },
    ...builder.threads.map((t) => ({ label: t.preview || "Untitled chat", checked: t.id === builder.threadId, onselect: () => openThread(t.id) })),
  ]);

  const accountItems = $derived([
    { heading: maskEmail(builder.email) ?? "ChatGPT" },
    { label: "Manage usage", hint: "Your ChatGPT plan's usage settings", onselect: manageUsage },
    { label: "Use a different account", onselect: () => signIn(true) },
    { separator: true },
    { label: "Sign out", onselect: signOut },
  ]);

  const modelItems = $derived(
    builder.models.map((m) => ({
      label: m.name,
      checked: m.id === builder.model,
      onselect: () => {
        builder.model = m.id;
        remember();
      },
    })),
  );

  const effortHints = { low: "Quick answers, light checking", medium: "Balanced", high: "Reads more pages before it answers" };
  const effortItems = $derived(
    EFFORTS.map((e) => ({
      label: effortLabel[e],
      hint: effortHints[e],
      checked: e === builder.effort,
      onselect: () => {
        builder.effort = e;
        remember();
      },
    })),
  );

  const suggestions = [
    "Check my list for problems",
    "Add weather and texture mods that run well on a GTX 1060",
    "Explain what each patcher step does and whether I need it",
  ];

  const manageUsage = () => openUrl(USAGE_URL);

  // Follow new output while the reader is at the bottom.
  $effect(() => {
    JSON.stringify(builder.turns);
    if (stick && scroller) tick().then(() => (scroller.scrollTop = scroller.scrollHeight));
  });

  function onscroll() {
    stick = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
  }

  function submit(text = draft) {
    if (!text.trim() || builder.working || !builder.model) return;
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
    {#if ready}
      <Menu items={threadItems} class="btn quiet small thread" width={300}>
        {#snippet button()}<span class="tname">{thread?.preview || "New chat"}</span>{/snippet}
      </Menu>
    {/if}
    <span class="grow"></span>
    {#if ready || builder.auth === "noPlan"}
      <Menu items={accountItems} align="right" class="btn quiet small acct" width={250} title="ChatGPT account">
        {#snippet button()}Account{/snippet}
      </Menu>
    {/if}
    <button class="btn quiet small hide" onclick={() => (app.builderOpen = false)} title="Hide Builder">Hide</button>
  </header>

  {#if pack.proposal && !findPendingTurn()}
    <div class="standalone"><Proposal /></div>
  {/if}

  {#if !builder.ready}
    <div class="center weak">Loading…</div>
  {:else if !ready}
    <div class="signin">
      {#if builder.auth === "expired"}
        <p class="lead">Your ChatGPT sign-in has expired.</p>
        <p>Sign in again to keep using Builder. Your conversations are still here.</p>
      {:else if builder.auth === "noPlan"}
        <p class="lead">Pip isn't allowed to use your ChatGPT plan.</p>
        <p>You're signed in{builder.email ? ` as ${maskEmail(builder.email)}` : ""}, but plan use wasn't allowed. Sign in again and allow it to use Builder.</p>
      {:else}
        <p class="lead">Builder searches Nexus, reads mod pages and the Viva New Vegas guide, and drafts changes to your list.</p>
        <p>You decide what goes in. Nothing is downloaded or installed until you press Install.</p>
        <p>It runs on your ChatGPT plan.</p>
      {/if}
      {#if builder.signingIn != null}
        <div class="waiting">
          <span class="pulse"></span>
          <span>Finish signing in in your browser.</span>
          <button class="btn small quiet" onclick={cancelSignIn}>Cancel</button>
        </div>
        {#if builder.signingIn}
          <div class="again">
            <button class="linkish" onclick={() => openUrl(builder.signingIn)}>Open the sign-in page again</button>
            <button class="linkish" onclick={copyLink}>{copied ? "Copied" : "Copy the link"}</button>
          </div>
          <p class="weak fine">The link only works in a browser on this computer.</p>
        {/if}
      {:else}
        <button class="btn primary big" onclick={() => signIn(false)}>Continue with ChatGPT</button>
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
        {#if builder.models.length}
          <Menu items={modelItems} up class="btn quiet small pick" width={220} title="Model">
            {#snippet button()}{model?.name ?? builder.model}{/snippet}
          </Menu>
          <Menu items={effortItems} up class="btn quiet small pick" width={260} title="How long Builder thinks before answering">
            {#snippet button()}{effortLabel[builder.effort] ?? builder.effort}{/snippet}
          </Menu>
        {:else}
          <span class="nomodels" title={builder.modelError ?? ""}>No models</span>
          <button type="button" class="btn quiet small" onclick={retryModels}>Retry</button>
        {/if}
        <span class="grow"></span>
        {#if builder.working}
          <button type="button" class="btn small send" onclick={stop}>Stop</button>
        {:else}
          <button type="submit" class="btn small primary send" disabled={!draft.trim() || !builder.model}>Send</button>
        {/if}
      </div>
    </form>
    <div class="plan">
      <span>Using ChatGPT plan</span>
      <button class="linkish" onclick={manageUsage}>Manage usage</button>
    </div>
  {/if}

  {#if ready && !builder.welcomed}
    <div class="scrim">
      <div class="notice" role="dialog" aria-modal="true" aria-labelledby="welcome-title">
        <h3 id="welcome-title">You're using your ChatGPT plan</h3>
        <p>Builder's requests use the usage included in your ChatGPT plan. You can review it and set limits for Pip in ChatGPT settings.</p>
        <div class="acts">
          <button class="btn quiet" onclick={manageUsage}>Manage usage</button>
          <button class="btn primary" onclick={welcomeSeen}>Got it</button>
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  .panel { position: relative; height: 100%; display: flex; flex-direction: column; min-height: 0; }
  .bar { display: flex; align-items: center; gap: 6px; height: 39px; padding: 0 8px 0 14px; border-bottom: 1px solid var(--line); flex: none; }
  h2 { margin: 0 6px 0 0; font: 600 16px var(--cond); color: var(--strong); }
  .bar :global(.thread) { max-width: 230px; color: var(--weak); }
  .bar :global(.thread:hover) { color: var(--strong); }
  .tname { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hide, .bar :global(.acct) { color: var(--weak); }
  .bar :global(.acct:hover) { color: var(--strong); }
  .standalone { padding: 10px 14px 0; flex: none; }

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
  .send { min-width: 58px; justify-content: center; }
  .nomodels { color: var(--weak); font-size: 12.5px; padding: 0 6px; }

  .plan { flex: none; display: flex; align-items: baseline; gap: 8px; margin: -4px 12px 9px; font-size: 12px; color: var(--weak); }
  .linkish { border: 0; background: none; padding: 0; color: var(--text); text-decoration: underline; text-decoration-color: var(--line); text-underline-offset: 2px; cursor: pointer; font: inherit; }
  .linkish:hover { color: var(--strong); text-decoration-color: currentColor; }
  .again { display: flex; gap: 16px; margin-top: 14px; font-size: 12.5px; }

  .scrim { position: absolute; inset: 0; display: grid; place-items: center; padding: 18px; background: rgba(0, 0, 0, .45); }
  .notice { max-width: 340px; padding: 18px 18px 14px; background: var(--raised); border: 1px solid var(--line); border-radius: 8px; box-shadow: 0 12px 32px rgba(0, 0, 0, .45); }
  .notice h3 { margin: 0 0 8px; font: 600 17px var(--cond); color: var(--strong); }
  .notice p { margin: 0 0 14px; line-height: 1.5; }
  .acts { display: flex; justify-content: flex-end; gap: 6px; }
</style>
