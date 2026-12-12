<script>
  import { useApiKey } from "./state.svelte.js";

  // Providers that speak Chat Completions (or OpenAI's own API). "other" asks for an address.
  const PROVIDERS = [
    { id: "openai", name: "OpenAI", base: "", hint: "sk-..." },
    { id: "openrouter", name: "OpenRouter", base: "https://openrouter.ai/api/v1", hint: "sk-or-..." },
    { id: "llama", name: "Meta Llama API", base: "https://api.llama.com/compat/v1", hint: "LLM|..." },
    { id: "other", name: "Other (enter an address)", base: "", hint: "API key" },
  ];

  let open = $state(false);
  let provider = $state("openai");
  let custom = $state("");
  let key = $state("");
  let busy = $state(false);
  let error = $state("");

  const chosen = $derived(PROVIDERS.find((p) => p.id === provider));
  const address = $derived(provider === "other" ? custom.trim() : chosen.base);
  const ready = $derived(key.trim() && (provider !== "other" || custom.trim()));

  async function save(e) {
    e.preventDefault();
    if (!ready || busy) return;
    busy = true;
    error = "";
    const err = await useApiKey(key, address);
    busy = false;
    if (err) error = err;
    else {
      key = "";
      open = false;
    }
  }

  function cancel() {
    open = false;
    key = "";
    error = "";
  }
</script>

{#if !open}
  <button type="button" class="linkish" onclick={() => (open = true)}>Use an API key instead</button>
{:else}
  <form class="keyform" onsubmit={save}>
    <select class="field provider" aria-label="Provider" bind:value={provider} disabled={busy}>
      {#each PROVIDERS as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
    </select>
    {#if provider === "other"}
      <input
        class="field wide"
        type="url"
        spellcheck="false"
        placeholder="https://example.com/v1"
        aria-label="Provider address"
        bind:value={custom}
        disabled={busy}
      />
    {/if}
    <input
      class="field wide"
      type="password"
      autocomplete="off"
      spellcheck="false"
      placeholder={chosen.hint}
      aria-label="{chosen.name} API key"
      bind:value={key}
      disabled={busy}
    />
    <button class="btn small" type="submit" disabled={busy || !ready}>{busy ? "Checking…" : "Save key"}</button>
    <button class="btn small quiet" type="button" onclick={cancel}>Cancel</button>
  </form>
  {#if error}<p class="todo keyerr">{error}</p>{/if}
  <p class="weak keynote">
    {#if provider === "openai"}
      Builder is billed to your OpenAI API account, not a ChatGPT plan.
    {:else}
      Builder is billed to your {provider === "other" ? "provider" : chosen.name} account. It needs a model that can call tools.
    {/if}
    The key is stored encrypted for your Windows user and only ever sent to {provider === "other" ? "that address" : chosen.name}.
  </p>
{/if}

<style>
  .keyform { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; margin-top: 8px; }
  .keyform .wide { flex: 1 1 200px; min-width: 0; }
  .keyform .provider { flex: 0 0 auto; }
  .keyerr { margin: 8px 0 0; font-size: 12.5px; color: var(--accent); }
  .keynote { margin: 8px 0 0; font-size: 12.5px; }
  .linkish { border: 0; background: none; padding: 0; color: var(--text); text-decoration: underline; text-decoration-color: var(--line); text-underline-offset: 2px; cursor: pointer; font: inherit; font-size: 12.5px; }
  .linkish:hover { color: var(--strong); text-decoration-color: currentColor; }
</style>
