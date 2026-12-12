<script>
  import { app, builder, signIn, cancelSignIn, signOut, chooseInstance, refreshNexus, openFolder, openExternalUrl, USAGE_URL, removeApiKey } from "./state.svelte.js";
  import { voice, VOICE_MODELS, setVoiceModel } from "./speech.svelte.js";
  import { effortLabel, maskEmail, shortPath } from "./format.js";
  import ApiKey from "./ApiKey.svelte";
  import Menu from "./Menu.svelte";

  const s = $derived(app.setup);
  const n = $derived(app.nexus);
  const via = { MO2: "through Mod Organizer's login", file: "with a key saved by pipmod", env: "with the NEXUS_API_KEY variable" };
  const instanceItems = $derived(
    app.instances.map(([name, path]) => ({ label: name, hint: shortPath(path), checked: name === s?.mo2.instance, onselect: () => chooseInstance(name) })),
  );
  const model = $derived(builder.models.find((m) => m.id === builder.model));
  const voiceStatus = $derived(
    voice.modelReady
      ? `Ready (${voice.device === "webgpu" ? "WebGPU" : "WASM"})`
      : "Downloads locally on first mic use",
  );
</script>

<div class="page">
  {#if !s}
    <section class="card">
      <h2>Mod Organizer 2</h2>
      <p class="todo">{app.setupError ?? "Looking for Mod Organizer…"}</p>
      {#if app.instances.length}
        <p class="weak">Pick the instance that runs New Vegas:</p>
        <Menu items={instanceItems} class="btn small" width={340}>{#snippet button()}Choose an instance{/snippet}</Menu>
      {:else}
        <p class="weak note">Pip installs into a Mod Organizer 2 instance set up for Fallout: New Vegas. Create one in Mod Organizer, then come back here.</p>
      {/if}
    </section>
  {:else}
    <div class="grid">
      <section class="card">
        <div class="cardhead">
          <h2>Game</h2>
          {#if s.game.patched4gb && s.game.xnvse && s.game.dlc === s.game.dlcTotal}
            <span class="badge ok">Ready</span>
          {:else}
            <span class="badge todo">Needs setup</span>
          {/if}
        </div>
        <dl>
          <dt>Fallout: New Vegas</dt>
          <dd>{s.game.store ?? ""} <span class="path">{shortPath(s.game.path) ?? "Not set in the instance"}</span></dd>
          <dt>4GB patch</dt>
          <dd>{#if s.game.patched4gb}<span class="ok">Patched</span> <span class="weak">The original is kept as FalloutNV_backup.exe.</span>{:else if s.game.patched4gb === false}<span class="todo">Not patched</span> <span class="weak">Play starts the game through nvse_loader.exe until it is.</span>{:else}<span class="weak">Couldn't read FalloutNV.exe</span>{/if}</dd>
          <dt>Script extender</dt>
          <dd>{#if s.game.xnvse}<span class="ok">xNVSE {s.game.xnvse}</span>{:else}<span class="todo">Not installed</span>{/if}</dd>
          <dt>DLC</dt>
          <dd>{#if s.game.dlc === s.game.dlcTotal}All {s.game.dlc} official add-ons found{:else}<span class="todo">{s.game.dlc} of {s.game.dlcTotal} official add-ons found</span>{/if}</dd>
        </dl>
      </section>

      <section class="card">
        <div class="cardhead">
          <h2>Mod Organizer 2</h2>
          <span class="badge" class:todo={s.mo2.running}>{s.mo2.running ? "Running" : "Closed"}</span>
        </div>
        <dl>
          <dt>Instance</dt>
          <dd>{s.mo2.instance} {#if s.mo2.version}<span class="weak">MO2 {s.mo2.version}</span>{/if}
            {#if app.instances.length > 1}<Menu items={instanceItems} width={340}>{#snippet button()}Change{/snippet}</Menu>{/if}</dd>
          <dt>Profile</dt>
          <dd>{s.mo2.profile}{#if s.mo2.profileSaves} <span class="weak">with its own saves, so the saves in My Games stay untouched</span>{:else} <span class="todo">shares the saves in My Games.</span> <span class="weak">Turn on profile-specific saves in Mod Organizer's profile settings to keep testing away from them.</span>{/if}</dd>
          <dt>Folder</dt>
          <dd><span class="path">{shortPath(s.mo2.path)}</span> <button class="btn small quiet" onclick={() => openFolder("mods")}>Open mods folder</button></dd>
          <dt>Status</dt>
          <dd>{s.mo2.running ? "Running. Close it before installing." : "Closed"}</dd>
        </dl>
      </section>

      <section class="card">
        <div class="cardhead">
          <h2>Nexus Mods</h2>
          {#if n?.connected && n?.premium}
            <span class="badge ok">Premium</span>
          {:else if n?.connected}
            <span class="badge todo">Free</span>
          {:else if n}
            <span class="badge todo">Disconnected</span>
          {/if}
        </div>
        <dl>
          <dt>Account</dt>
          <dd>
            {#if !n}<span class="weak">Checking…</span>
            {:else if n.connected}<span class="ok">Connected</span> <span class="weak">as {n.name} {via[n.via] ?? ""}</span>
              {#if !n.premium}<span class="todo">Not Premium, so Pip can't download for you.</span>{/if}
            {:else}<span class="todo">Not connected</span> <span class="weak">{n.error}</span>
              <span class="weak">Click Connect to Nexus in Mod Organizer's settings, then</span> <button class="btn small quiet" onclick={refreshNexus}>Check again</button>
            {/if}
          </dd>
          <dt></dt>
          <dd class="weak note">Downloads go through your own account, so they count the same as clicking Download on the site. Premium is needed for Pip to download for you.</dd>
        </dl>
      </section>

      <section class="card">
        <div class="cardhead">
          <h2>Builder</h2>
          {#if builder.auth === "signedIn"}
            <span class="badge ok">Signed in</span>
          {:else}
            <span class="badge">Signed out</span>
          {/if}
        </div>
        <dl>
          <dt>{builder.method === "apiKey" ? `${builder.provider ?? "OpenAI"} API key` : "ChatGPT account"}</dt>
          <dd>
            {#if builder.auth === "signedIn" && builder.method === "apiKey"}
              <span class="ok">In use</span> <span class="weak">billed to your {builder.provider ?? "OpenAI"} account</span>
              <button class="btn small quiet" onclick={removeApiKey}>Remove key</button>
            {:else if builder.auth === "signedIn"}
              <span class="ok">Signed in</span> {#if builder.email}<span class="weak">as {maskEmail(builder.email)}</span>{/if}
              <button class="btn small quiet" onclick={() => openExternalUrl(USAGE_URL)}>Manage usage</button>
              <button class="btn small quiet" onclick={signOut}>Sign out</button>
            {:else if builder.signingIn != null}
              <span class="weak">Finish signing in in your browser.</span>
              <button class="btn small quiet" onclick={cancelSignIn}>Cancel</button>
            {:else}
              {#if builder.auth === "expired"}<span class="todo">Sign-in expired</span>
              {:else if builder.auth === "noPlan"}<span class="todo">Not allowed to use your plan</span>
              {:else}<span class="weak">Not signed in</span>
              {/if}
              <button class="btn small" onclick={() => signIn(false)}>Continue with ChatGPT</button>
              {#if builder.auth === "noPlan"}<button class="btn small quiet" onclick={signOut}>Sign out</button>{/if}
              <div class="keyinline"><ApiKey /></div>
            {/if}
          </dd>
          {#if builder.auth === "signedIn" && builder.model}
            <dt>Model</dt>
            <dd>{model?.name ?? builder.model}, {effortLabel[builder.effort]?.toLowerCase()} reasoning</dd>
          {/if}
          <dt>Voice input</dt>
          <dd class="voicecfg">
            <div class="segctrl" role="radiogroup" aria-label="Local Whisper model">
              {#each VOICE_MODELS as vm}
                <button
                  type="button"
                  role="radio"
                  aria-checked={voice.model === vm.id}
                  class="segbtn"
                  class:on={voice.model === vm.id}
                  disabled={voice.status !== "idle"}
                  title={vm.hint}
                  onclick={() => setVoiceModel(vm.id)}
                >
                  <span>{vm.label}</span>
                  <span class="weak vsz">{vm.size}</span>
                </button>
              {/each}
            </div>
            <span class="weak vstatus" class:ok={voice.modelReady}>{voiceStatus}</span>
          </dd>
          <dt>What it can reach</dt>
          <dd class="weak note">The open pack's recipe, which is the only file it can change, and your Mod Organizer setup and downloads, which it can only read. It searches Nexus and reads mod pages and the guide. It has no way to run programs, install anything or start the game. Each edit waits for you to accept or discard it.</dd>
        </dl>
      </section>
    </div>
  {/if}
</div>

<style>
  .page { overflow: auto; padding: 18px 20px 36px; }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(380px, 100%), 1fr));
    gap: 14px;
    max-width: 1120px;
  }
  .card {
    background: var(--side); border: 1px solid var(--line); border-radius: 7px;
    padding: 16px 18px;
  }
  .cardhead {
    display: flex; align-items: center; justify-content: space-between; gap: 10px;
    padding-bottom: 10px; margin-bottom: 12px; border-bottom: 1px solid var(--line-soft);
  }
  h2 { margin: 0; font: 600 17px var(--cond); color: var(--strong); }
  .badge {
    font-size: 11.5px; font-weight: 500; padding: 1px 8px; border-radius: 999px;
    background: var(--bg); border: 1px solid var(--line); color: var(--weak);
  }
  .badge.ok { color: var(--ok); background: var(--ok-soft); border-color: var(--ok-border); }
  .badge.todo { color: var(--accent); background: var(--accent-soft); border-color: var(--accent-dim); }

  dl { display: grid; grid-template-columns: 145px 1fr; gap: 10px 16px; margin: 0; font-size: 13.5px; }
  dt { color: var(--weak); }
  dd { margin: 0; display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 8px; color: var(--strong); min-width: 0; }
  dd .btn { align-self: center; }
  .path { font: 12px var(--mono); color: var(--text); word-break: break-all; }
  .ok { color: var(--ok); }
  .todo { color: var(--accent); }
  .keyinline { margin-top: 8px; }
  .note { max-width: 60ch; line-height: 1.5; }

  .voicecfg { flex-direction: column; align-items: flex-start; gap: 6px; }
  .segctrl {
    display: inline-flex; flex-wrap: wrap; max-width: 100%; padding: 2px; border-radius: 6px;
    background: var(--well); border: 1px solid var(--line); gap: 2px;
  }
  .segbtn {
    display: inline-flex; align-items: center; gap: 5px;
    height: 25px; padding: 0 9px; border: 0; border-radius: 4px; white-space: nowrap;
    background: transparent; color: var(--weak); font-size: 12.5px; cursor: pointer;
    transition: background 100ms ease, color 100ms ease;
  }
  .segbtn:hover { color: var(--text); }
  .segbtn.on { background: var(--raised); color: var(--strong); }
  .vsz { font-size: 11.5px; }
  .vstatus { font-size: 12px; }
</style>
