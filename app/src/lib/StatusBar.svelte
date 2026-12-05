<script>
  import { app, pack, builder } from "./state.svelte.js";
  import { bytes, effortLabel } from "./format.js";

  const model = $derived(builder.models.find((m) => m.id === builder.model));
</script>

<footer class="status">
  {#if app.nexus}
    <span><span class="dot" class:ok={app.nexus.connected && app.nexus.premium}></span>{app.nexus.connected ? (app.nexus.premium ? "Nexus Premium" : "Nexus, not Premium") : "Nexus not connected"}</span>
  {/if}
  {#if app.setup}
    <span>MO2 {app.setup.mo2.running ? "is running" : "closed"}</span>
    <span>{app.setup.game.xnvse ? `xNVSE ${app.setup.game.xnvse}` : "No xNVSE"}</span>
  {/if}
  <span class="grow"></span>
  {#if pack.installing}
    <span class="amber">{#if pack.installing.phase === "plan"}Asking Nexus which files the list means…{:else if pack.installing.phase === "install"}Installing {pack.installing.current}{:else}Downloading, {bytes(pack.installing.done)} of {bytes(pack.installing.total)}{/if}</span>
  {/if}
  {#if builder.auth === "signedIn" && model}
    <span>Builder: {model.name}, {effortLabel[builder.effort]?.toLowerCase()}{builder.working ? ", working" : ""}</span>
  {/if}
</footer>

<style>
  .status {
    grid-area: status; display: flex; align-items: center; gap: 18px; padding: 0 12px;
    background: var(--side); border-top: 1px solid var(--line); color: var(--weak); font-size: 12.5px; white-space: nowrap; overflow: hidden;
  }
  .grow { flex: 1; }
  .dot { display: inline-block; width: 6px; height: 6px; border-radius: 2px; margin-right: 6px; vertical-align: 1px; }
  .dot { background: var(--amber); }
  .dot.ok { background: var(--ok); }
  .amber { color: var(--amber); }
</style>
