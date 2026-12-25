<script lang="ts">
  import { onMount } from 'svelte';
  import { getMenuBarIcon, setMenuBarIcon, type MenuBarIcon } from '#lib/api.ts';
  import { preview } from './account.svelte';
  import { setTheme, theme, type ThemeChoice } from '#lib/theme.svelte.ts';

  const choices: { id: ThemeChoice; label: string }[] = [
    { id: 'light', label: 'Light' },
    { id: 'dark', label: 'Dark' },
    { id: 'system', label: 'System' }
  ];

  const icons: { id: MenuBarIcon; label: string }[] = [
    { id: 'body', label: 'Full Byte' },
    { id: 'solid', label: 'Solid' },
    { id: 'outline', label: 'Outline' },
    { id: 'color', label: 'Color' }
  ];

  /** Null where there is no menu bar (Windows, Linux). */
  let icon = $state<MenuBarIcon | null>(null);
  let iconError = $state<string | null>(null);

  onMount(() => {
    if (preview) icon = 'body';
    else getMenuBarIcon().then((i) => (icon = i)).catch(() => {});
  });

  async function pickIcon(next: MenuBarIcon) {
    const before = icon;
    icon = next;
    iconError = null;
    if (preview) return;
    try {
      await setMenuBarIcon(next);
    } catch (e) {
      icon = before;
      iconError = String(e);
    }
  }

  // Arrow keys move through the choices, as in any radio group.
  function onKey<T extends string>(e: KeyboardEvent, choices: { id: T }[], current: T | null, pick: (id: T) => void, prefix: string) {
    const i = choices.findIndex((c) => c.id === current);
    const step = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const next = choices[(i + step + choices.length) % choices.length];
    pick(next.id);
    document.getElementById(`${prefix}-${next.id}`)?.focus();
  }
</script>

<div class="st-stack">
  <section class="st-group" aria-labelledby="theme-h">
    <h2 id="theme-h" class="st-group-title">Theme</h2>
    <div class="st-card">
      <div class="themes" role="radiogroup" aria-labelledby="theme-h" tabindex="-1" onkeydown={(e) => onKey(e, choices, theme.choice, setTheme, 'theme')}>
        {#each choices as c (c.id)}
          {@const on = theme.choice === c.id}
          <button
            id="theme-{c.id}"
            type="button"
            role="radio"
            class="theme"
            aria-checked={on}
            tabindex={on ? 0 : -1}
            onclick={() => setTheme(c.id)}
          >
            <span class="shot shot--{c.id}" aria-hidden="true">
              <!-- A small drawing of the app in that theme: the sidebar, a title, a card with bars. -->
              <span class="half half--light"><span class="mini"><span class="m-side"><i></i><i></i><i></i></span><span class="m-main"><b></b><span class="m-card"><em style="height:40%"></em><em style="height:70%"></em><em style="height:55%"></em><em class="a" style="height:85%"></em><em style="height:35%"></em></span></span></span></span>
              {#if c.id !== 'light'}
                <span class="half half--dark"><span class="mini"><span class="m-side"><i></i><i></i><i></i></span><span class="m-main"><b></b><span class="m-card"><em style="height:40%"></em><em style="height:70%"></em><em style="height:55%"></em><em class="a" style="height:85%"></em><em style="height:35%"></em></span></span></span></span>
              {/if}
            </span>
            <span class="theme-label">
              <span class="radio" aria-hidden="true"></span>
              {c.label}
            </span>
          </button>
        {/each}
      </div>
    </div>
  </section>

  {#if icon}
    <section class="st-group" aria-labelledby="icon-h">
      <h2 id="icon-h" class="st-group-title">Menu bar icon</h2>
      <div class="st-card">
        <div class="themes icons" role="radiogroup" aria-labelledby="icon-h" tabindex="-1" onkeydown={(e) => onKey(e, icons, icon, pickIcon, 'icon')}>
          {#each icons as c (c.id)}
            {@const on = icon === c.id}
            <button id="icon-{c.id}" type="button" role="radio" class="theme" aria-checked={on} tabindex={on ? 0 : -1} onclick={() => pickIcon(c.id)}>
              <span class="shot bar" aria-hidden="true">
                {#if c.id === 'color'}
                  <img src="/favicon.png" alt="" />
                {:else}
                  <span class="glyph" style:mask-image="url(/menu-bar/{c.id}.svg)" style:-webkit-mask-image="url(/menu-bar/{c.id}.svg)"></span>
                {/if}
              </span>
              <span class="theme-label">
                <span class="radio" aria-hidden="true"></span>
                {c.label}
              </span>
            </button>
          {/each}
        </div>
        {#if iconError}<p class="st-status st-status--error" role="alert">{iconError}</p>{/if}
      </div>
    </section>
  {/if}
</div>

<style>
  .themes {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--s-4);
    outline: none;
  }

  .icons {
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }

  @container (max-width: 480px) {
    .themes {
      grid-template-columns: minmax(0, 1fr);
    }

    .icons {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }

  .theme {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 0;
    border: 0;
    background: transparent;
    text-align: left;
    color: var(--ink);
  }

  .shot {
    position: relative;
    display: block;
    /* Everything inside is absolutely positioned, so the drawing has no width of its own.
       Older WebKit (macOS 12) doesn't stretch an aspect-ratio flex item and shrinks it to a dot. */
    width: 100%;
    aspect-ratio: 16 / 10;
    border-radius: 12px;
    overflow: hidden;
    box-shadow: 0 0 0 1px var(--line-strong);
    transition:
      transform 180ms var(--ease),
      box-shadow 180ms var(--ease);
  }

  .theme[aria-checked='true'] .shot {
    box-shadow:
      0 0 0 2px var(--accent),
      0 0 0 6px var(--accent-tint);
  }

  @media (hover: hover) and (pointer: fine) {
    .theme:hover .shot {
      transform: translateY(-2px);
    }

    .theme[aria-checked='false']:hover .shot {
      box-shadow: 0 0 0 1px var(--muted);
    }
  }

  .theme:active .shot {
    transform: translateY(0) scale(0.985);
    transition-duration: var(--m-press);
  }

  .theme:focus-visible {
    outline: none;
  }

  .theme:focus-visible .shot {
    outline: 2px solid var(--accent);
    outline-offset: 6px;
  }

  /* Each half carries its own palette, whatever the app's theme is now. */
  .half {
    position: absolute;
    inset: 0;
    display: block;
  }

  .half--light {
    --b: #ffffff;
    --s: #f1f1f1;
    --l: #e2e2e2;
    --i: #111111;
    --f: #d4d4d4;
    --a: #1a4be0;
  }

  .half--dark {
    --b: #0e0e0f;
    --s: #1c1c1e;
    --l: #2a2a2d;
    --i: #f1f1f2;
    --f: #3a3a3e;
    --a: #5b84ff;
  }

  /* System: light on the left, dark on the right, split on a diagonal. */
  .shot--system .half--dark {
    clip-path: polygon(62% 0, 100% 0, 100% 100%, 38% 100%);
  }

  .mini {
    position: absolute;
    inset: 0;
    display: grid;
    grid-template-columns: 28% 1fr;
    background: var(--b);
  }

  .m-side {
    display: flex;
    flex-direction: column;
    gap: 7%;
    padding: 14% 10%;
    border-right: 1px solid var(--l);
  }

  .m-side i {
    display: block;
    height: 7px;
    border-radius: 3px;
    background: var(--f);
  }

  .m-side i:first-child {
    width: 70%;
    background: var(--i);
  }

  .m-main {
    display: flex;
    flex-direction: column;
    gap: 10%;
    padding: 12% 10%;
  }

  .m-main b {
    display: block;
    width: 46%;
    height: 9px;
    border-radius: 3px;
    background: var(--i);
  }

  .m-card {
    flex: 1;
    display: flex;
    align-items: flex-end;
    gap: 8%;
    padding: 10% 10% 9%;
    border-radius: 6px;
    background: var(--s);
  }

  .m-card em {
    flex: 1;
    border-radius: 2px;
    background: var(--i);
  }

  .m-card em.a {
    background: var(--a);
  }

  .bar {
    display: grid;
    place-items: center;
    aspect-ratio: auto;
    height: 72px;
    background: var(--raised);
  }

  .bar img {
    width: 36px;
    height: 36px;
  }

  .glyph {
    width: 44px;
    height: 36px;
    background: var(--ink);
    mask-repeat: no-repeat;
    mask-size: contain;
    -webkit-mask-repeat: no-repeat;
    -webkit-mask-size: contain;
  }

  .theme-label {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 24px;
    font-size: 15px;
    font-weight: 500;
  }

  .radio {
    position: relative;
    width: 18px;
    height: 18px;
    flex-shrink: 0;
    border-radius: 50%;
    box-shadow: inset 0 0 0 1.5px var(--line-strong);
    transition: box-shadow var(--m-in) var(--ease);
  }

  .theme[aria-checked='true'] .radio {
    box-shadow: inset 0 0 0 5px var(--accent);
  }
</style>
