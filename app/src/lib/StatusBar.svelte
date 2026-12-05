<script>
  import { app, pack, builder } from "./state.svelte.js";
  import { bytes, effortLabel } from "./format.js";

  const model = $derived(builder.models.find((m) => m.id === builder.model));
</script>

<footer class="status">
  {#if app.setup}
    <span><span class="dot ok"></span>Nexus Premium</span>
    <span>MO2 {app.setup.mo2.running ? "is running" : "closed"}</span>
    <span>xNVSE {app.setup.game.xnvse}</span>
  {/if}
  <span class="grow"></span>
  {#if pack.installing}
    <span class="amber">Installing {pack.installing.current}, {bytes(pack.installing.done)} of {bytes(pack.installing.total)}</span>
  {/if}
  {#if builder.account}
    <span>Builder: {model?.displayName}, {effortLabel[builder.effort]?.toLowerCase()}{builder.working ? ", working" : ""}</span>
  {/if}
</footer>

<style>
  .status {
    grid-area: status; display: flex; align-items: center; gap: 18px; padding: 0 12px;
    background: var(--side); border-top: 1px solid var(--line); color: var(--weak); font-size: 12.5px; white-space: nowrap; overflow: hidden;
  }
  .grow { flex: 1; }
  .dot { display: inline-block; width: 6px; height: 6px; border-radius: 2px; margin-right: 6px; vertical-align: 1px; }
  .dot.ok { background: var(--ok); }
  .amber { color: var(--amber); }
</style>
