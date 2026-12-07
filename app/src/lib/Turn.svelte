<script>
  import { render } from "./markdown.js";
  import { USAGE_URL, openExternalUrl } from "./state.svelte.js";
  import Work from "./Work.svelte";
  import Proposal from "./Proposal.svelte";

  let { turn } = $props();

  const user = $derived(turn.items.find((i) => i.type === "userMessage"));
  const userText = $derived(user?.content?.map((c) => c.text).join("\n") ?? "");
  const work = $derived(turn.items.filter((i) => !["userMessage", "agentMessage"].includes(i.type)));
  const messages = $derived(turn.items.filter((i) => i.type === "agentMessage"));
  const live = $derived(turn.status === "inProgress");
</script>

<article class="turn">
  {#if userText}<div class="you">{userText}</div>{/if}

  {#if work.length || live}
    <Work items={work} {live} startedAt={turn.startedAt} completedAt={turn.completedAt} />
  {/if}

  {#each messages as m (m.id)}
    <div class="reply">{@html render(m.text)}{#if live && m === messages[messages.length - 1]}<span class="cursor"></span>{/if}</div>
  {/each}

  {#if turn.approval}
    <Proposal {turn} />
  {/if}

  {#if turn.error?.manageUsage}
    <div class="limit" role="alert">
      <h3>Usage limit reached</h3>
      <p>{turn.error.message}</p>
      <button class="btn small primary" onclick={() => openExternalUrl(USAGE_URL)}>Manage usage</button>
    </div>
  {:else if turn.error?.message}
    <p class="stopped">{turn.error.message}</p>
  {:else if turn.status === "failed"}
    <p class="stopped">Builder couldn't finish this turn.</p>
  {/if}

  {#if turn.status === "interrupted"}
    <p class="stopped">Stopped.</p>
  {/if}
</article>

<style>
  .turn { margin-bottom: 22px; }
  .you {
    padding: 9px 12px; margin-bottom: 10px; white-space: pre-wrap;
    background: var(--raised); border: 1px solid var(--line); border-radius: 7px;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.03);
    color: var(--strong); line-height: 1.45;
  }
  .reply { color: var(--text); line-height: 1.58; }
  .reply :global(p) { margin: 0 0 9px; }
  .reply :global(ul), .reply :global(ol) { margin: 0 0 9px; padding-left: 20px; }
  .reply :global(li) { margin-bottom: 4px; }
  .reply :global(li::marker) { color: var(--weak); }
  .reply :global(strong) { color: var(--strong); font-weight: 600; }
  .reply :global(code) {
    background: var(--well); border: 1px solid var(--line-soft);
    padding: 1px 5px; border-radius: 4px; color: var(--strong);
  }
  .reply :global(blockquote) { margin: 0 0 9px; padding: 2px 0 2px 10px; border-left: 2px solid var(--line-hi); color: var(--weak); }
  .cursor { display: inline-block; width: 7px; height: 14px; margin-left: 2px; vertical-align: -2px; background: var(--accent); animation: blink 1s steps(1) infinite; }
  @keyframes blink { 50% { opacity: 0; } }
  .stopped { color: var(--weak); font-size: 13px; margin: 0; }
  .limit { padding: 11px 13px 13px; background: var(--raised); border: 1px solid var(--line-hi); border-radius: 7px; }
  .limit h3 { margin: 0 0 4px; font: 600 15px var(--cond); color: var(--strong); }
  .limit p { margin: 0 0 10px; font-size: 13px; line-height: 1.45; }
</style>
