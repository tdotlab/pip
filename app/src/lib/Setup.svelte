<script>
  import { app, builder, signIn, signOut } from "./state.svelte.js";
  import { effortLabel } from "./format.js";

  const s = $derived(app.setup);
  const model = $derived(builder.models.find((m) => m.id === builder.model));
</script>

{#if s}
  <div class="page">
    <section>
      <h2>Game</h2>
      <dl>
        <dt>Fallout: New Vegas</dt>
        <dd>{s.game.store} <span class="path">{s.game.path}</span></dd>
        <dt>4GB patch</dt>
        <dd>{#if s.game.patched4gb}<span class="ok">Patched</span> <span class="weak">The original is kept as FalloutNV_backup.exe.</span>{:else}<span class="todo">Not patched</span>{/if}</dd>
        <dt>Script extender</dt>
        <dd>{#if s.game.xnvse}<span class="ok">xNVSE {s.game.xnvse}</span>{:else}<span class="todo">Not installed</span>{/if}</dd>
        <dt>DLC</dt>
        <dd>All {s.game.dlc} official add-ons found</dd>
      </dl>
    </section>

    <section>
      <h2>Mod Organizer 2</h2>
      <dl>
        <dt>Instance</dt>
        <dd>{s.mo2.instance} <span class="weak">MO2 {s.mo2.version}</span> <button class="btn small quiet">Change</button></dd>
        <dt>Profile</dt>
        <dd>{s.mo2.profile}{#if s.mo2.profileSaves} <span class="weak">with its own saves, so the saves in My Games stay untouched</span>{/if}</dd>
        <dt>Folder</dt>
        <dd><span class="path">{s.mo2.path}</span></dd>
        <dt>Status</dt>
        <dd>{s.mo2.running ? "Running. Close it before installing." : "Closed"}</dd>
      </dl>
    </section>

    <section>
      <h2>Nexus Mods</h2>
      <dl>
        <dt>Account</dt>
        <dd>{#if s.nexus.connected}<span class="ok">Connected</span> <span class="weak">through Mod Organizer's login{s.nexus.premium ? ", Premium" : ""}</span>{:else}<span class="todo">Not connected</span>{/if}</dd>
        <dt></dt>
        <dd class="weak note">Downloads go through your own account, so they count the same as clicking Download on the site. Premium is needed for Pip to download for you.</dd>
      </dl>
    </section>

    <section>
      <h2>Builder</h2>
      <dl>
        <dt>Codex account</dt>
        <dd>
          {#if builder.account}
            <span class="ok">Signed in</span> <span class="weak">ChatGPT {builder.account.planType}, {builder.account.email}</span>
            <button class="btn small quiet" onclick={signOut}>Sign out</button>
          {:else}
            <span class="weak">Not signed in</span> <button class="btn small" onclick={signIn}>Sign in with ChatGPT</button>
          {/if}
        </dd>
        <dt>Default model</dt>
        <dd>{model?.displayName ?? builder.model}, {effortLabel[builder.effort]} reasoning</dd>
        <dt>What it may do</dt>
        <dd>Search Nexus, read mod pages and the guide, and edit this pack's recipe after you accept. It can't install, delete or launch anything.</dd>
        <dt>Codex</dt>
        <dd class="weak">{s.codex.version}, bundled with Pip</dd>
      </dl>
    </section>
  </div>
{/if}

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
