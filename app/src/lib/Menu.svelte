<script>
  import { tick } from "svelte";
  // A button that opens a list of choices. Items: { label, hint, checked, onselect, separator }.
  let { items, button, up = false, align = "left", class: cls = "btn quiet small", title = undefined, width = 240 } = $props();

  let open = $state(false);
  let root;
  let trigger;
  let popup = $state();
  let active = $state(-1);

  const choosable = $derived(items.filter((i) => !i.separator && !i.heading));

  function toggle() {
    open = !open;
    active = open ? Math.max(0, choosable.findIndex((i) => i.checked)) : -1;
    if (open) {
      tick().then(() => popup?.focus());
    }
  }

  function choose(item) {
    open = false;
    item.onselect?.();
    tick().then(() => trigger?.focus());
  }

  function onkey(e) {
    if (!open) return;
    if (e.key === "Escape") {
      open = false;
      e.stopPropagation();
      tick().then(() => trigger?.focus());
    } else if (e.key === "ArrowDown") {
      active = (active + 1) % choosable.length;
      e.preventDefault();
    } else if (e.key === "ArrowUp") {
      active = (active - 1 + choosable.length) % choosable.length;
      e.preventDefault();
    } else if (e.key === "Home") {
      active = 0;
      e.preventDefault();
    } else if (e.key === "End") {
      active = choosable.length - 1;
      e.preventDefault();
    } else if (e.key === "Enter" && active >= 0) {
      choose(choosable[active]);
      e.preventDefault();
    }
  }

  function outside(e) {
    if (open && root && !root.contains(e.target)) open = false;
  }
</script>

<svelte:window onpointerdown={outside} />

<div class="menu" bind:this={root} onkeydown={onkey} role="presentation">
  <button type="button" class={cls} {title} bind:this={trigger} aria-haspopup="menu" aria-expanded={open} onclick={toggle}>
    {@render button()}
    <svg class="caret" class:open width="9" height="6" viewBox="0 0 9 6" aria-hidden="true"><path d="M1 1l3.5 3.5L8 1" fill="none" stroke="currentColor" stroke-width="1.4" /></svg>
  </button>
  {#if open}
    <div class="pop" class:up class:right={align === "right"} role="menu" tabindex="-1" bind:this={popup} style:width="{width}px">
      {#each items as item}
        {#if item.separator}
          <div class="sep"></div>
        {:else if item.heading}
          <div class="heading">{item.heading}</div>
        {:else}
          {@const i = choosable.indexOf(item)}
          <button
            type="button"
            class="item"
            class:active={i === active}
            role="menuitemradio"
            aria-checked={!!item.checked}
            onpointerenter={() => (active = i)}
            onclick={() => choose(item)}
          >
            <span class="mark">{#if item.checked}<svg width="10" height="8" viewBox="0 0 10 8"><path d="M1 4l3 3 5-6" fill="none" stroke="currentColor" stroke-width="1.6" /></svg>{/if}</span>
            <span class="text">
              <span class="label">{item.label}</span>
              {#if item.hint}<span class="hint">{item.hint}</span>{/if}
            </span>
            {#if item.side}<span class="side">{item.side}</span>{/if}
          </button>
        {/if}
      {/each}
    </div>
  {/if}
</div>

<style>
  .menu { position: relative; display: inline-flex; min-width: 0; }
  .menu > button { min-width: 0; }
  .caret { flex: none; opacity: 0.65; transition: transform 120ms ease; }
  .caret.open { transform: rotate(180deg); }
  .pop {
    position: absolute; top: calc(100% + 5px); left: 0; z-index: 50;
    max-width: 90vw; padding: 4px;
    background: var(--raised); border: 1px solid var(--line-hi); border-radius: 7px;
    box-shadow: 0 14px 36px rgba(0, 0, 0, 0.55), inset 0 1px 0 rgba(255, 255, 255, 0.04);
    animation: pop-in 90ms ease-out;
  }
  .pop.up { top: auto; bottom: calc(100% + 5px); }
  .pop.right { left: auto; right: 0; }
  @keyframes pop-in {
    from { opacity: 0; transform: translateY(-3px); }
    to { opacity: 1; transform: translateY(0); }
  }
  .pop.up { animation-name: pop-in-up; }
  @keyframes pop-in-up {
    from { opacity: 0; transform: translateY(3px); }
    to { opacity: 1; transform: translateY(0); }
  }
  .item {
    display: flex; align-items: flex-start; gap: 8px; width: 100%;
    padding: 6px 8px; border: 0; border-radius: 4px; background: none; text-align: left; cursor: pointer;
    transition: background 80ms ease;
  }
  .item.active { background: var(--select); }
  .mark { width: 12px; flex: none; padding-top: 3px; color: var(--accent); }
  .text { display: flex; flex-direction: column; min-width: 0; flex: 1; }
  .label { color: var(--strong); font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hint { color: var(--weak); font-size: 12.5px; line-height: 1.35; }
  .side { color: var(--weak); font-size: 12.5px; padding-top: 1px; }
  .sep { height: 1px; margin: 4px 4px; background: var(--line); }
  .heading { padding: 6px 8px 3px; color: var(--weak); font-size: 12px; font-weight: 500; }
</style>
