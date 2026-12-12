<script>
  import { tick } from "svelte";
  import { app, pack, builder, findPendingTurn, openThread, newThread, send, stop, signIn, cancelSignIn, signOut, removeApiKey, welcomeSeen, remember, retryModels, openExternalUrl, EFFORTS, USAGE_URL } from "./state.svelte.js";
  import { voice, startRecording, cancelRecording, stopAndTranscribe, clearVoiceError } from "./speech.svelte.js";
  import { effortLabel, maskEmail } from "./format.js";
  import ApiKey from "./ApiKey.svelte";
  import Menu from "./Menu.svelte";
  import Proposal from "./Proposal.svelte";
  import Turn from "./Turn.svelte";

  let copied = $state(false);
  let welcomeBtn = $state();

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
  const recSeconds = $derived(Math.floor(voice.elapsedMs / 1000));
  const recClock = $derived(`${Math.floor(recSeconds / 60)}:${String(recSeconds % 60).padStart(2, "0")}`);

  const threadItems = $derived([
    { label: "New chat", onselect: newThread },
    { separator: true },
    { heading: "Earlier" },
    ...builder.threads.map((t) => ({ label: t.preview || "Untitled chat", checked: t.id === builder.threadId, onselect: () => openThread(t.id) })),
  ]);

  const accountItems = $derived(
    builder.method === "apiKey"
      ? [{ heading: `${builder.provider ?? "OpenAI"} API key` }, { label: "Remove key", onselect: removeApiKey }]
      : [
          { heading: maskEmail(builder.email) ?? "ChatGPT" },
          { label: "Manage usage", hint: "Your ChatGPT plan's usage settings", onselect: manageUsage },
          { label: "Use a different account", onselect: () => signIn(true) },
          { separator: true },
          { label: "Sign out", onselect: signOut },
        ],
  );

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

  const manageUsage = () => openExternalUrl(USAGE_URL);

  // Follow new output while the reader is at the bottom.
  $effect(() => {
    const n = builder.turns.length;
    const last = n ? builder.turns[n - 1] : null;
    const lastItems = last?.items?.length ?? 0;
    const lastItem = lastItems ? last.items[lastItems - 1] : null;
    void last?.status;
    void lastItem?.text?.length;
    void lastItem?.summary?.length;
    if (stick && scroller) tick().then(() => (scroller.scrollTop = scroller.scrollHeight));
  });

  function onscroll() {
    stick = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
  }

  function submit(text = builder.draft) {
    if (!text.trim() || builder.working || !builder.model) return;
    send(text);
    builder.draft = "";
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

  function insertTranscript(text) {
    const clean = text.trim();
    if (!clean) return;
    const el = input;
    const start = el && typeof el.selectionStart === "number" ? el.selectionStart : builder.draft.length;
    const end = el && typeof el.selectionEnd === "number" ? el.selectionEnd : builder.draft.length;
    const before = builder.draft.slice(0, start);
    const after = builder.draft.slice(end);
    const needLeadSpace = before.length > 0 && !/\s$/.test(before);
    const needTrailSpace = after.length > 0 && !/^\s/.test(after);
    const mid = (needLeadSpace ? " " : "") + clean + (needTrailSpace ? " " : "");
    builder.draft = before + mid + after;
    const caret = before.length + (needLeadSpace ? 1 : 0) + clean.length;
    tick().then(() => {
      resize();
      if (input) {
        input.focus();
        input.setSelectionRange(caret, caret);
      }
    });
  }

  async function toggleMic() {
    if (voice.status === "recording") {
      const text = await stopAndTranscribe();
      if (text) insertTranscript(text);
    } else if (voice.status === "idle") {
      await startRecording(finishMic);
    }
  }

  async function finishMic() {
    const text = await stopAndTranscribe();
    if (text) insertTranscript(text);
  }

  $effect(() => {
    if (ready && !builder.welcomed && welcomeBtn) {
      tick().then(() => welcomeBtn?.focus());
    }
  });

  function onwindowkey(e) {
    if (!app.builderOpen || !ready) return;
    if (e.key === "Escape") {
      if (!builder.welcomed) {
        e.preventDefault();
        welcomeSeen();
        return;
      }
      if (voice.status !== "idle") {
        e.preventDefault();
        cancelRecording();
        return;
      }
    }
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase() === "m") {
      if (voice.status === "idle" || voice.status === "recording") {
        e.preventDefault();
        toggleMic();
      }
    }
  }
</script>

<svelte:window onkeydown={onwindowkey} />

<div class="panel">
  <header class="bar">
    <div class="titlewrap">
      <span
        class="hdot"
        class:working={builder.working}
        class:rec={voice.status === "recording"}
        title={voice.status === "recording" ? "Listening" : builder.working ? "Working" : "Ready"}
      ></span>
      <h2>Builder</h2>
    </div>
    {#if ready}
      <Menu items={threadItems} class="btn quiet small thread" width={290}>
        {#snippet button()}<span class="tname">{thread?.preview || "New chat"}</span>{/snippet}
      </Menu>
      <button
        type="button"
        class="btn quiet icon small newbtn"
        title="New chat"
        aria-label="New chat"
        disabled={builder.working}
        onclick={newThread}
      >
        <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true">
          <path d="M8 3.2v9.6M3.2 8h9.6" />
        </svg>
      </button>
    {/if}
    <span class="grow"></span>
    {#if ready || builder.auth === "noPlan"}
      <Menu items={accountItems} align="right" class="btn quiet small acct" width={250} title="ChatGPT account">
        {#snippet button()}Account{/snippet}
      </Menu>
    {/if}
    <button class="btn quiet icon small hide" onclick={() => (app.builderOpen = false)} title="Hide Builder" aria-label="Hide Builder">
      <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true">
        <path d="M4 4l8 8M12 4l-8 8" />
      </svg>
    </button>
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
            <button class="linkish" onclick={() => openExternalUrl(builder.signingIn)}>Open the sign-in page again</button>
            <button class="linkish" onclick={copyLink}>{copied ? "Copied" : "Copy the link"}</button>
          </div>
          <p class="weak fine">The link only works in a browser on this computer.</p>
        {/if}
      {:else}
        <button class="btn primary big" onclick={() => signIn(false)}>Continue with ChatGPT</button>
        <div class="keyslot"><ApiKey /></div>
      {/if}
      <p class="weak fine">Pip opens your browser for this and never sees your password. You can build and install lists without Builder.</p>
    </div>
  {:else}
    <div class="log" bind:this={scroller} {onscroll}>
      {#if !builder.turns.length}
        <div class="empty">
          <div class="emblem">
            <svg width="28" height="28" viewBox="0 0 64 64" aria-hidden="true">
              <defs>
                <linearGradient id="empty-die" x1="0" y1="0" x2="0" y2="1">
                  <stop offset="0" stop-color="#28231c" />
                  <stop offset="1" stop-color="#15120e" />
                </linearGradient>
              </defs>
              <rect x="4" y="4" width="56" height="56" rx="13" fill="url(#empty-die)" stroke="#3a332a" stroke-width="2" />
              <circle cx="32" cy="32" r="10.5" fill="#d6443a" />
            </svg>
          </div>
          <p class="weak">Builder works on <span class="strong">this pack</span> and can see your Mod Organizer setup. Ask or dictate what you want:</p>
          {#each suggestions as s}
            <button class="suggest" onclick={() => submit(s)}>
              <span class="stext">{s}</span>
              <span class="sarrow" aria-hidden="true">→</span>
            </button>
          {/each}
        </div>
      {:else}
        {#each builder.turns as turn (turn.id)}
          <Turn {turn} />
        {/each}
      {/if}
    </div>

    {#if voice.error}
      <div class="verror" role="status">
        <span>{voice.error}</span>
        <button type="button" class="vclose" onclick={clearVoiceError} aria-label="Dismiss voice notice">
          <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round">
            <path d="M2.5 2.5l7 7M9.5 2.5l-7 7" />
          </svg>
        </button>
      </div>
    {/if}

    <form class="composer" class:recording={voice.status === "recording"} onsubmit={(e) => (e.preventDefault(), submit())}>
      <textarea
        bind:this={input}
        bind:value={builder.draft}
        oninput={resize}
        onkeydown={onkey}
        rows="2"
        placeholder={builder.working ? "Builder is working. You can stop it below." : voice.status === "recording" ? "Listening… speak naturally, then press ✓" : "Ask for mods, a fix, or a whole list"}
        aria-label="Message to Builder"
      ></textarea>

      {#if voice.status === "starting"}
        <div class="row vprogress" aria-live="polite">
          <span class="vspin"></span>
          <span class="vlabel">Starting microphone…</span>
          <span class="grow"></span>
          <button type="button" class="btn small quiet" onclick={cancelRecording}>Cancel</button>
        </div>
      {:else if voice.status === "recording"}
        <div class="row dict" aria-live="polite">
          <span class="recdot"></span>
          <span class="rectime mono">{recClock}</span>
          <div class="wave" aria-hidden="true">
            {#each voice.levels as lvl}
              <span class="wbar" style:height="{Math.round(lvl * 22)}px"></span>
            {/each}
          </div>
          <button type="button" class="btn small quiet dcancel" onclick={cancelRecording} title="Cancel dictation (Esc)" aria-label="Cancel dictation">
            <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round">
              <path d="M2.5 2.5l7 7M9.5 2.5l-7 7" />
            </svg>
          </button>
          <button type="button" class="btn small primary ddone" onclick={finishMic} title="Finish and transcribe (Alt+M)" aria-label="Done dictating">
            <svg width="13" height="13" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
              <path d="M2.5 7.5l3 3 6-6.5" />
            </svg>
          </button>
        </div>
      {:else if voice.status === "loading" || voice.status === "transcribing"}
        <div class="row vprogress" aria-live="polite">
          {#if voice.status === "loading"}
            <span class="vspin"></span>
            <span class="vlabel">Downloading Whisper ({voice.model}.en)… <span class="mono">{voice.downloadProgress}%</span></span>
            <div class="vpbar"><div class="vpfill" style:width="{voice.downloadProgress}%"></div></div>
          {:else}
            <span class="vspin"></span>
            <span class="vlabel">Transcribing locally…</span>
            <span class="grow"></span>
          {/if}
          <button type="button" class="btn small quiet" onclick={cancelRecording} title="Cancel (Esc)">Cancel</button>
        </div>
      {:else}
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
          <button
            type="button"
            class="btn quiet icon small mic"
            onclick={toggleMic}
            title="Dictate with local Whisper (Alt+M)"
            aria-label="Dictate message"
          >
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <rect x="5.75" y="2" width="4.5" height="7.5" rx="2.25" />
              <path d="M3.25 7.75a4.75 4.75 0 009.5 0M8 12.5v2" />
            </svg>
          </button>
          {#if builder.working}
            <button type="button" class="btn small send" onclick={stop}>Stop</button>
          {:else}
            <button type="submit" class="btn small primary send" disabled={!builder.draft.trim() || !builder.model}>Send</button>
          {/if}
        </div>
      {/if}
    </form>
    <div class="plan">
      {#if builder.method === "apiKey"}
        <span>Using your {builder.provider ?? "OpenAI"} API key</span>
      {:else}
        <span>Using ChatGPT plan</span>
        <button class="linkish" onclick={manageUsage}>Manage usage</button>
      {/if}
    </div>
  {/if}

  {#if ready && !builder.welcomed}
    <div class="scrim">
      <div class="notice" role="dialog" aria-modal="true" aria-labelledby="welcome-title">
        <h3 id="welcome-title">You're using your ChatGPT plan</h3>
        <p>Builder's requests use the usage included in your ChatGPT plan. You can review it and set limits for Pip in ChatGPT settings.</p>
        <div class="acts">
          <button class="btn quiet" onclick={manageUsage}>Manage usage</button>
          <button class="btn primary" bind:this={welcomeBtn} onclick={welcomeSeen}>Got it</button>
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  .panel { position: relative; height: 100%; display: flex; flex-direction: column; min-height: 0; }
  .bar { display: flex; align-items: center; gap: 4px; height: 38px; padding: 0 8px 0 14px; border-bottom: 1px solid var(--line); flex: none; }
  .titlewrap { display: flex; align-items: center; gap: 7px; margin-right: 4px; }
  .hdot { width: 6px; height: 6px; border-radius: 50%; background: var(--weak); opacity: 0.55; }
  .hdot.working { background: var(--accent); opacity: 1; animation: pulse 1.1s ease-in-out infinite; }
  .hdot.rec { background: var(--error); opacity: 1; animation: pulse 0.9s ease-in-out infinite; }
  h2 { margin: 0; font: 600 15.5px var(--cond); color: var(--strong); }
  .bar :global(.thread) { max-width: 210px; color: var(--weak); }
  .bar :global(.thread:hover) { color: var(--strong); }
  .tname { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .newbtn, .hide, .bar :global(.acct) { color: var(--weak); }
  .newbtn:hover:not(:disabled), .hide:hover, .bar :global(.acct:hover) { color: var(--strong); }
  .standalone { padding: 10px 14px 0; flex: none; }

  .center { margin: auto; }
  .signin { padding: 28px 22px; display: flex; flex-direction: column; align-items: flex-start; gap: 0; max-width: 46ch; }
  .signin p { margin: 0 0 10px; }
  .signin .lead { color: var(--strong); font-size: 15.5px; line-height: 1.45; }
  .big { height: 36px; padding: 0 16px; margin-top: 8px; font-size: 15px; }
  .keyslot { margin-top: 16px; }
  .fine { font-size: 12.5px; margin-top: 18px !important; }
  .waiting { display: flex; align-items: center; gap: 10px; margin-top: 8px; color: var(--strong); }
  .pulse { width: 8px; height: 8px; border-radius: 50%; background: var(--accent); animation: pulse 1.2s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: 0.25; } }

  .log { flex: 1; min-height: 0; overflow-y: auto; padding: 14px 14px 8px; }
  .empty { padding: 14px 2px; display: flex; flex-direction: column; align-items: flex-start; gap: 7px; }
  .emblem { margin-bottom: 2px; }
  .empty p { margin: 0 0 6px; line-height: 1.5; }
  .suggest {
    display: flex; align-items: center; justify-content: space-between; gap: 10px;
    text-align: left; padding: 9px 11px; width: 100%;
    background: var(--bg); border: 1px solid var(--line); border-radius: 6px; color: var(--text); cursor: pointer;
    transition: background 120ms ease, border-color 120ms ease, color 120ms ease;
  }
  .sarrow { color: var(--weak); flex: none; transition: transform 120ms ease, color 120ms ease; }
  .suggest:hover { border-color: var(--line-hi); color: var(--strong); background: var(--hover); }
  .suggest:hover .sarrow { color: var(--accent); transform: translateX(2px); }

  .verror {
    flex: none; display: flex; align-items: flex-start; gap: 8px;
    margin: 0 10px 6px; padding: 7px 10px;
    background: var(--error-soft); border: 1px solid var(--error-border); border-radius: 6px;
    color: var(--strong); font-size: 12.5px; line-height: 1.4;
  }
  .verror span { flex: 1; }
  .vclose {
    flex: none; display: grid; place-items: center; width: 20px; height: 20px;
    border: 0; border-radius: 4px; background: transparent; color: var(--weak); cursor: pointer;
  }
  .vclose:hover { background: rgba(255, 255, 255, 0.08); color: var(--strong); }

  .composer {
    flex: none; margin: 0 10px 10px;
    background: var(--well); border: 1px solid var(--line); border-radius: 10px;
    box-shadow: inset 0 1px 3px rgba(0, 0, 0, 0.35);
    transition: border-color 120ms ease, box-shadow 120ms ease;
  }
  .composer:focus-within { border-color: var(--line-hi); }
  .composer.recording {
    border-color: var(--error-border);
    box-shadow: inset 0 1px 3px rgba(0, 0, 0, 0.35), 0 0 0 2px var(--accent-soft);
  }
  textarea {
    display: block; width: 100%; resize: none; border: 0; outline: none; background: none;
    padding: 10px 12px 4px; color: var(--strong); line-height: 1.45; max-height: 200px;
  }
  textarea::placeholder { color: var(--weak); }
  .row { display: flex; align-items: center; gap: 4px; min-height: 38px; padding: 4px 7px 6px; }
  .row :global(.pick) { color: var(--text); font-weight: 500; padding: 0 7px; }
  .grow { flex: 1; }
  .mic { color: var(--weak); }
  .mic:hover { color: var(--strong); }
  .send { min-width: 58px; justify-content: center; }
  .nomodels { color: var(--weak); font-size: 12.5px; padding: 0 6px; }

  .dict { gap: 8px; padding: 4px 7px 6px 11px; }
  .recdot { width: 7px; height: 7px; border-radius: 50%; background: var(--error); flex: none; animation: pulse 0.9s ease-in-out infinite; }
  .rectime { font-size: 12px; color: var(--strong); flex: none; min-width: 32px; }
  .wave {
    flex: 1; min-width: 0; height: 24px;
    display: flex; align-items: center; justify-content: flex-end; gap: 2px; overflow: hidden;
  }
  .wbar {
    width: 2.5px; min-height: 2px; border-radius: 999px;
    background: var(--accent); opacity: 0.92; transition: height 55ms linear;
  }
  .dcancel, .ddone { width: 28px; padding: 0; }
  .dcancel { color: var(--text); }

  .vprogress { gap: 8px; padding: 4px 10px 6px; }
  .vspin {
    width: 11px; height: 11px; flex: none; border-radius: 50%;
    border: 1.5px solid var(--line-hi); border-top-color: var(--accent);
    animation: spin 0.75s linear infinite;
  }
  @keyframes spin { to { transform: rotate(360deg); } }
  .vlabel { font-size: 12.5px; color: var(--text); white-space: nowrap; }
  .vpbar { flex: 1; height: 4px; border-radius: 999px; background: var(--raised); overflow: hidden; }
  .vpfill { height: 100%; background: var(--accent); transition: width 120ms linear; }

  .plan { flex: none; display: flex; align-items: baseline; gap: 8px; margin: -4px 12px 9px; font-size: 12px; color: var(--weak); }
  .linkish { border: 0; background: none; padding: 0; color: var(--text); text-decoration: underline; text-decoration-color: var(--line); text-underline-offset: 2px; cursor: pointer; font: inherit; }
  .linkish:hover { color: var(--strong); text-decoration-color: currentColor; }
  .again { display: flex; gap: 16px; margin-top: 14px; font-size: 12.5px; }

  .scrim { position: absolute; inset: 0; display: grid; place-items: center; padding: 18px; background: rgba(0, 0, 0, 0.55); }
  .notice {
    max-width: 340px; padding: 18px 18px 14px;
    background: var(--raised); border: 1px solid var(--line-hi); border-radius: 8px;
    box-shadow: 0 16px 40px rgba(0, 0, 0, 0.55);
  }
  .notice h3 { margin: 0 0 8px; font: 600 17px var(--cond); color: var(--strong); }
  .notice p { margin: 0 0 14px; line-height: 1.5; }
  .acts { display: flex; justify-content: flex-end; gap: 6px; }
</style>
