<script>
  import { app, pack, builder } from "./state.svelte.js";
  import { voice } from "./speech.svelte.js";
  import { bytes, effortLabel } from "./format.js";

  const model = $derived(builder.models.find((m) => m.id === builder.model));
  const recSeconds = $derived(Math.floor(voice.elapsedMs / 1000));
  const recClock = $derived(`${Math.floor(recSeconds / 60)}:${String(recSeconds % 60).padStart(2, "0")}`);
</script>

<footer class="status">
  {#if app.nexus}
    <span class="seg">
      <span class="dot" class:ok={app.nexus.connected && app.nexus.premium}></span>
      {app.nexus.connected ? (app.nexus.premium ? "Nexus Premium" : "Nexus, not Premium") : "Nexus not connected"}
    </span>
  {/if}
  {#if app.setup}
    <span class="seg">MO2 {app.setup.mo2.running ? "running" : "closed"}</span>
    <span class="seg">{app.setup.game.xnvse ? `xNVSE ${app.setup.game.xnvse}` : "No xNVSE"}</span>
  {/if}
  <span class="grow"></span>
  {#if pack.installing}
    <span class="seg accent">
      {#if pack.installing.phase === "plan"}Asking Nexus which files the list means…
      {:else if pack.installing.phase === "install"}Installing {pack.installing.current}
      {:else}Downloading, {bytes(pack.installing.done)} of {bytes(pack.installing.total)}{/if}
    </span>
  {/if}
  {#if voice.status === "recording"}
    <span class="seg rec"><span class="recdot"></span>Listening <span class="mono">{recClock}</span></span>
  {:else if voice.status === "loading"}
    <span class="seg accent">Whisper {voice.downloadProgress}%</span>
  {:else if voice.status === "transcribing"}
    <span class="seg accent">Transcribing…</span>
  {/if}
  {#if builder.auth === "signedIn" && model}
    <span class="seg">Builder: {model.name}, {effortLabel[builder.effort]?.toLowerCase()}{builder.working ? ", working" : ""}</span>
  {/if}
</footer>

<style>
  .status {
    grid-area: status; display: flex; align-items: center; gap: 0; padding: 0 12px;
    background: var(--side); border-top: 1px solid var(--line); color: var(--weak); font-size: 12px;
    white-space: nowrap; overflow: hidden;
  }
  .seg {
    display: inline-flex; align-items: center; gap: 6px; padding: 0 10px;
    border-right: 1px solid var(--line-soft); height: 14px;
  }
  .seg:first-child { padding-left: 0; }
  .seg:last-child { border-right: 0; padding-right: 0; }
  .grow { flex: 1; }
  .dot { display: inline-block; width: 6px; height: 6px; border-radius: 50%; background: var(--accent); }
  .dot.ok { background: var(--ok); }
  .accent { color: var(--accent); }
  .rec { color: var(--error); }
  .recdot { width: 6px; height: 6px; border-radius: 50%; background: var(--error); animation: blink 1s ease-in-out infinite; }
  @keyframes blink { 50% { opacity: 0.3; } }
</style>
