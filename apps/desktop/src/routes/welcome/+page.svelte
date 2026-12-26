<script lang="ts">
  import { onMount } from 'svelte';
  import { inTauri } from '#lib/api.ts';
  import { startPolling } from '#lib/live.svelte.ts';
  import { account } from '#lib/settings/account.svelte.ts';
  import '#lib/settings/settings.css';
  import '#lib/setup/setup.css';
  import { back, counted, flow, go, steps } from '#lib/setup/flow.svelte.ts';
  import TitleBar from '#lib/components/TitleBar.svelte';
  import HelloStep from '#lib/setup/HelloStep.svelte';
  import SignInStep from '#lib/setup/SignInStep.svelte';
  import ToolsStep from '#lib/setup/ToolsStep.svelte';
  import BrowserStep from '#lib/setup/BrowserStep.svelte';
  import AboutStep from '#lib/setup/AboutStep.svelte';
  import PrefsStep from '#lib/setup/PrefsStep.svelte';
  import PrivacyStep from '#lib/setup/PrivacyStep.svelte';
  import DoneStep from '#lib/setup/DoneStep.svelte';

  // The window has no native frame, so setup draws the dashboard's title bar, see-through.
  const framed = inTauri();
  const rounded = framed && /Linux/i.test(navigator.userAgent);
  let maximized = $state(false);

  const current = $derived(steps[flow.index].id);
  // The welcome and the end stand alone: no progress bar there.
  const inFlow = $derived(flow.index > 0 && flow.index < steps.length - 1);

  // Each new step starts at its top.
  let page = $state<HTMLElement>();
  $effect(() => {
    void flow.index;
    page?.scrollTo({ top: 0 });
  });

  // Byte hops when his face changes or you click him; the bubble pops for every new line.
  let hop = $state(0);
  let lastMood = flow.mood;
  $effect(() => {
    if (flow.mood !== lastMood) {
      lastMood = flow.mood;
      hop += 1;
    }
  });

  onMount(() => {
    if (rounded) document.documentElement.classList.add('transparent-window');
    // The browser preview (`vite dev`, no daemon) starts signed out (`?signed=in` to start
    // signed in), and `?step=tools` opens a step directly, so each one can be looked at.
    if (!framed) {
      const q = new URLSearchParams(location.search);
      account.previewSignedIn = q.get('signed') === 'in';
      const i = steps.findIndex((s) => s.id === q.get('step'));
      if (i > 0) go(i);
    }
    return startPolling(5_000);
  });
</script>

<svelte:head><title>Set up Hindsight</title></svelte:head>

<div class="frame" class:framed class:rounded={rounded && !maximized}>
  {#if framed}
    <TitleBar bind:maximized overlay />
  {/if}

  <div class="top">
    {#if flow.index > 0}
      <button class="btn btn--quiet btn--sm back" type="button" onclick={back}>
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m15 18-6-6 6-6" /></svg>
        Back
      </button>
    {/if}

    {#if inFlow}
      <ol class="progress" aria-label="Setup, step {flow.index} of {counted.length}">
        {#each counted as s, n (s.id)}
          {@const i = n + 1}
          <li class:done={i < flow.index} class:now={i === flow.index}>
            <button type="button" disabled={i > flow.furthest || i === flow.index} onclick={() => go(i)}
              aria-current={i === flow.index ? 'step' : undefined} aria-label={s.label}><span></span></button>
          </li>
        {/each}
      </ol>
    {/if}
  </div>

  <main class="page" bind:this={page}>
    <div class="column">
      <!-- Byte stands in the bottom-right corner, where his check-ins pop up once setup is
           over, so setup shows people where to look. Narrow or short windows have no room
           for that, and he stands at the top of the column instead. -->
      <aside class="guide" aria-label="Byte">
        {#key hop}
          <button class="byte" type="button" onclick={() => (hop += 1)} aria-hidden="true" tabindex="-1">
            <img src="/byte/byte-{flow.mood}.png" alt="" width="270" height="258" draggable="false" />
          </button>
        {/key}
        <div class="say" aria-live="polite">
          {#key flow.line}
            <p class="bubble">{flow.line}</p>
          {/key}
        </div>
      </aside>

      {#key flow.index}
        <div class="step-in">
          {#if current === 'hello'}
            <HelloStep />
          {:else if current === 'signin'}
            <SignInStep />
          {:else if current === 'tools'}
            <ToolsStep />
          {:else if current === 'browser'}
            <BrowserStep />
          {:else if current === 'about'}
            <AboutStep />
          {:else if current === 'prefs'}
            <PrefsStep />
          {:else if current === 'privacy'}
            <PrivacyStep />
          {:else}
            <DoneStep />
          {/if}
        </div>
      {/key}
    </div>
  </main>
</div>

<style>
  .frame {
    --titlebar-h: 0px;
    position: relative;
    height: 100vh;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }

  .frame.framed {
    --titlebar-h: 40px;
  }

  .frame.rounded {
    overflow: hidden;
    border-radius: var(--r-window);
  }

  .frame.rounded::after {
    content: '';
    position: absolute;
    inset: 0;
    z-index: 1000;
    border: 1px solid var(--line-strong);
    border-radius: inherit;
    pointer-events: none;
  }

  /* ---- the strip under the title bar: Back on the left, progress in the middle ---- */

  .top {
    position: relative;
    display: grid;
    place-items: center;
    flex-shrink: 0;
    height: calc(var(--titlebar-h) + 56px);
    padding-top: var(--titlebar-h);
  }

  .back {
    position: absolute;
    left: 20px;
    bottom: 10px;
    z-index: 11; /* above the see-through title bar */
    padding-left: 8px;
  }

  .back svg {
    width: 18px;
    height: 18px;
  }

  .progress {
    display: flex;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .progress button {
    display: grid;
    place-items: center;
    width: 44px;
    height: 32px;
    padding: 0;
    border: 0;
    background: none;
  }

  .progress button:disabled {
    cursor: default;
  }

  .progress span {
    width: 100%;
    height: 4px;
    border-radius: 2px;
    background: var(--line-strong);
    transition: background-color 240ms var(--ease);
  }

  .progress .done span,
  .progress .now span {
    background: var(--accent);
  }

  @media (hover: hover) and (pointer: fine) {
    .progress button:not(:disabled):hover span {
      background: var(--accent-hover);
    }
  }

  /* ---- the page: one centred column ---- */

  /* Setup fits the window and never scrolls; only a window too small to hold a step
     scrolls, rather than cutting its buttons off. The bar stays hidden until a window is
     clearly too small, since a step coming in would make it flash. */
  .page {
    flex: 1;
    min-height: 0;
    overflow: hidden auto;
    scrollbar-width: none;
    padding: 0 24px;
  }

  @media (max-height: 620px), (max-width: 560px) {
    .page {
      scrollbar-width: auto;
    }
  }

  .column {
    display: flex;
    flex-direction: column;
    justify-content: center;
    width: 100%;
    max-width: 600px;
    min-height: 100%;
    margin: 0 auto;
    padding: 8px 0 32px;
  }

  /* Shorter windows: the steps tighten up so they still fit. */
  @media (max-height: 900px) {
    .column :global(.su-step) {
      gap: var(--s-5);
    }

    .column :global(.su-title) {
      font-size: 40px;
    }

    .column :global(.su-lede) {
      font-size: 16px;
    }

    .column :global(.st-card--rows > li),
    .column :global(.st-card--rows .st-row) {
      min-height: 60px;
      padding-block: 10px;
    }
  }

  .step-in {
    animation: step-in 320ms 40ms var(--ease-enter) both;
  }

  /* ---- Byte and his bubble, as in the check-in popup ---- */

  .guide {
    display: grid;
    grid-template-columns: auto minmax(0, max-content);
    align-items: end;
    justify-content: center;
    column-gap: 6px;
    margin-bottom: var(--s-5);
  }

  /* Wide and tall enough: the corner, beside the column and never over it. The frame is the
     nearest positioned box, so he stays put whatever the column does. */
  @media (min-width: 1180px) and (min-height: 700px) {
    .guide {
      position: absolute;
      right: 28px;
      bottom: 20px;
      z-index: 5;
      margin: 0;
    }

    .guide .say {
      max-width: 280px;
    }
  }

  /* Not quite wide enough for him and his bubble side by side: the bubble stands on top. */
  @media (min-width: 1180px) and (max-width: 1439px) and (min-height: 700px) {
    .guide {
      grid-template-columns: auto;
      justify-items: end;
    }

    .guide .say {
      order: -1;
      max-width: 240px;
    }

    .guide .bubble {
      margin-bottom: 14px;
      transform-origin: 80% 100%;
    }

    .guide .bubble::after {
      left: auto;
      right: 44px;
      bottom: -8px;
      border-left: 0;
      border-right: 1px solid var(--line);
      border-bottom-left-radius: 0;
      border-bottom-right-radius: 3px;
    }
  }

  .byte {
    display: block;
    padding: 0;
    border: 0;
    background: none;
    cursor: pointer;
    transform-origin: 50% 100%;
    animation: hop 460ms var(--ease-enter) both;
  }

  .byte img {
    width: 104px;
    height: auto;
    margin-bottom: -4px;
    user-select: none;
    transform-origin: 50% 100%;
    transition: transform var(--m-out) var(--ease);
  }

  @media (hover: hover) and (pointer: fine) {
    .byte:hover img {
      transform: translateY(-3px);
      transition-duration: var(--m-in);
    }
  }

  .byte:active img {
    transform: scale(1.03, 0.95);
    transition-duration: var(--m-press);
  }

  .say {
    min-width: 0;
    max-width: 320px;
  }

  .bubble {
    position: relative;
    margin-bottom: 24px;
    padding: 14px 18px;
    background: var(--bg);
    border: 1px solid var(--line);
    border-radius: var(--r-card);
    box-shadow: var(--shadow-pop);
    font-size: 15px;
    font-weight: 500;
    line-height: 1.45;
    letter-spacing: -0.005em;
    text-wrap: pretty;
    transform-origin: 0% 100%;
    animation: pop 280ms 60ms var(--ease-enter) both;
  }

  /* The tail points down-left at Byte. */
  .bubble::after {
    content: '';
    position: absolute;
    left: -7px;
    bottom: 18px;
    width: 14px;
    height: 14px;
    background: var(--bg);
    border-left: 1px solid var(--line);
    border-bottom: 1px solid var(--line);
    border-bottom-left-radius: 3px;
    transform: rotate(45deg);
  }











  @keyframes step-in {
    from {
      opacity: 0;
      transform: translateY(10px);
    }
  }

  @keyframes hop {
    0% {
      opacity: 0;
      transform: translateY(16px) scale(0.94, 1.02);
    }
    55% {
      opacity: 1;
      transform: translateY(-8px) scale(1.02, 0.98);
    }
    100% {
      transform: none;
    }
  }

  @keyframes pop {
    from {
      opacity: 0;
      transform: translateY(8px) scale(0.95);
    }
  }

  @media (max-width: 560px) {
    .page {
      padding: 0 16px;
    }

    .back {
      left: 8px;
    }

    .progress button {
      width: 32px;
    }

    .byte img {
      width: 80px;
    }
  }
</style>
