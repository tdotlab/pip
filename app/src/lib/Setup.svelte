<script>
  import { app, builder, signIn, cancelSignIn, signOut, chooseInstance, refreshNexus, openFolder, USAGE_URL } from "./state.svelte.js";
  import { openUrl } from "./backend.js";
  import { effortLabel, maskEmail, shortPath } from "./format.js";
  import Menu from "./Menu.svelte";

  const s = $derived(app.setup);
  const n = $derived(app.nexus);
  const via = { MO2: "through Mod Organizer's login", file: "with a key saved by pipmod", env: "with the NEXUS_API_KEY variable" };
  const instanceItems = $derived(
    app.instances.map(([name, path]) => ({ label: name, hint: shortPath(path), checked: name === s?.mo2.instance, onselect: () => chooseInstance(name) })),
  );
  const model = $derived(builder.models.find((m) => m.id === builder.model));
</script>

<div class="page">
  {#if !s}
    <section>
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
    <section>
      <h2>Game</h2>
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

    <section>
      <h2>Mod Organizer 2</h2>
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

    <section>
      <h2>Nexus Mods</h2>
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

    <section>
      <h2>Builder</h2>
      <dl>
        <dt>ChatGPT account</dt>
        <dd>
          {#if builder.auth === "signedIn"}
            <span class="ok">Signed in</span> {#if builder.email}<span class="weak">as {maskEmail(builder.email)}</span>{/if}
            <button class="btn small quiet" onclick={() => openUrl(USAGE_URL)}>Manage usage</button>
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
          {/if}
        </dd>
        {#if builder.auth === "signedIn" && builder.model}
          <dt>Model</dt>
          <dd>{model?.name ?? builder.model}, {effortLabel[builder.effort]?.toLowerCase()} reasoning</dd>
        {/if}
        <dt>What it can reach</dt>
        <dd class="note">The open pack's recipe, which is the only file it can change, and your Mod Organizer setup and downloads, which it can only read. It searches Nexus and reads mod pages and the guide. It has no way to run programs, install anything or start the game. Each edit waits for you to accept or discard it.</dd>
      </dl>
    </section>
  {/if}
</div>

<style>
  .page { overflow: auto; padding: 8px 28px 40px; }
  section { max-width: 880px; padding: 18px 0; border-bottom: 1px solid var(--line-soft); }
  h2 { margin: 0 0 10px; font: 600 19px var(--cond); color: var(--strong); }
  dl { display: grid; grid-template-columns: 180px 1fr; gap: 9px 20px; margin: 0; }
  dt { color: var(--weak); }
  dd { margin: 0; display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 8px; color: var(--strong); }
  dd .btn { align-self: center; }
  .path { font: 12.5px var(--mono); color: var(--text); }
  .ok { color: var(--ok); }
  .todo { color: var(--amber); }
  .note { max-width: 62ch; }
</style>
