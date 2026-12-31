<script lang="ts">
  import { onMount, tick } from 'svelte';
  import {
    byteDismiss,
    byteSubmit,
    getBytePrompt,
    inTauri,
    onBytePrompt,
    type BytePrompt
  } from '#lib/api.ts';

  // Demo prompts so the UI can be checked in a plain browser tab (`npm run dev`):
  // /byte, /byte?mode=info, /byte?mode=error; &fail=1 makes saving fail
  const demos: Record<string, BytePrompt> = {
    note: { mode: 'note', text: 'What do you want to note?', mood: 'wave' },
    info: { mode: 'info', text: 'Snapshot saved.', mood: 'happy' },
    error: {
      mode: 'info',
      text: 'Could not save that: cannot reach the Hindsight daemon',
      mood: 'dumb'
    }
  };

  let prompt = $state<BytePrompt | null>(null);
  let shown = $state(0); // bumps on every new prompt so the entrance plays again
  let note = $state('');
  let busy = $state(false);
  /** Why the last try to save didn't work; what you typed stays for another. */
  let failed = $state<string | null>(null);
  let field = $state<HTMLInputElement>();
  let dismissTimer: ReturnType<typeof setTimeout> | undefined;

  function show(p: BytePrompt) {
    clearTimeout(dismissTimer);
    prompt = p;
    shown += 1;
    note = '';
    busy = false;
    failed = null;
    if (p.mode === 'info') {
      // Errors stay a little longer: they're worth reading.
      dismissTimer = setTimeout(() => void dismiss(), p.mood === 'dumb' ? 6000 : 2500);
    } else {
      queueMicrotask(() => field?.focus());
    }
  }

  /** After a command, show whatever Rust says is current (e.g. a notice that waited), else clear. */
  async function settle() {
    const next = inTauri() ? await getBytePrompt().catch(() => null) : null;
    if (next) show(next);
    else prompt = null;
  }

  async function save() {
    const text = note.trim();
    if (!text || busy) return;
    busy = true;
    failed = null;
    try {
      if (inTauri()) await byteSubmit(text);
      else if (new URLSearchParams(location.search).has('fail')) throw 'cannot reach the Hindsight daemon';
    } catch (e) {
      failed = String(e);
      busy = false;
      await tick(); // the field was off while saving, which took the keyboard from it
      field?.focus();
      return;
    }
    await settle();
  }

  async function dismiss() {
    clearTimeout(dismissTimer);
    if (inTauri()) await byteDismiss();
    await settle(); // a notice may have been waiting for the note to close
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void save();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      void dismiss();
    }
  }

  onMount(() => {
    // The window is transparent; the page must not paint a background of its own.
    document.documentElement.style.background = 'transparent';
    document.body.style.background = 'transparent';

    let unlisten: (() => void) | undefined;
    if (inTauri()) {
      void getBytePrompt().then((p) => p && show(p));
      void onBytePrompt(show).then((u) => (unlisten = u));
    } else {
      const mode = new URLSearchParams(location.search).get('mode') ?? 'note';
      show(demos[mode] ?? demos.note);
      if (prompt?.mode === 'info') clearTimeout(dismissTimer); // keep demos on screen
    }
    return () => {
      unlisten?.();
      clearTimeout(dismissTimer);
    };
  });
</script>

<svelte:window onkeydown={(e) => prompt?.mode === 'info' && e.key === 'Escape' && dismiss()} />

<main>
  {#if prompt}
    {#key shown}
      <div class="scene" class:scene--info={prompt.mode === 'info'}>
        <img
          class="byte"
          src={`/byte/byte-${prompt.mood}.png`}
          alt=""
          width="84"
          height="80"
          draggable="false"
          data-tauri-drag-region
        />

        <section class="bubble" aria-live="polite" aria-labelledby="byte-text">
          {#if prompt.mode === 'info'}
            <button class="icon-btn close" type="button" onclick={dismiss} aria-label="Close">
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8" /></svg>
            </button>
          {:else}
            <div class="head" data-tauri-drag-region>
              <span class="label" data-tauri-drag-region>
                <b data-tauri-drag-region>Note</b>
              </span>
              <button class="skip" type="button" onclick={dismiss} disabled={busy}>Cancel</button>
            </div>
          {/if}

          <p id="byte-text" class="text" data-tauri-drag-region>{prompt.text}</p>

          {#if prompt.mode !== 'info'}
            <div class="entry">
              <input
                bind:this={field}
                bind:value={note}
                onkeydown={onKey}
                type="text"
                placeholder="Write it down"
                aria-labelledby="byte-text"
                disabled={busy}
              />
              <button class="btn btn--primary" type="button" onclick={save} disabled={busy || !note.trim()}>
                Save note
              </button>
            </div>
            {#if failed}<p class="failed" role="alert">Not saved: {failed}</p>{/if}
          {/if}
        </section>
      </div>
    {/key}
  {/if}
</main>

<style>
  main {
    height: 100vh;
    overflow: hidden;
    padding: 12px;
    display: flex;
    flex-direction: column;
    justify-content: flex-end; /* the window sits in the screen corner: hug its bottom edge */
  }

  .scene {
    display: grid;
    grid-template-columns: 84px minmax(0, 1fr);
    align-items: end;
    column-gap: 6px;
  }

  /* ---- Byte ---- */

  .byte {
    width: 84px;
    height: auto;
    margin-bottom: -4px;
    cursor: grab;
    user-select: none;
    transform-origin: 50% 100%;
    animation: hop 420ms var(--ease-enter) both;
  }



  /* ---- the speech bubble ---- */

  .bubble {
    position: relative;
    margin-bottom: 22px;
    padding: 16px 20px 20px;
    background: var(--bg);
    border: 1px solid var(--line);
    border-radius: var(--r-card);
    box-shadow: var(--shadow-pop);
    display: flex;
    flex-direction: column;
    gap: 10px;
    transform-origin: 0% 100%;
    animation: pop 260ms 70ms var(--ease-enter) both;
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

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    cursor: grab;
    user-select: none;
  }

  .label {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-width: 0;
    font-size: 14px;
  }

  .label b {
    font-weight: 600;
  }

  .skip {
    padding: 4px 0;
    border: 0;
    background: none;
    font-size: 14px;
    color: var(--accent);
    text-decoration: underline;
    text-underline-offset: 3px;
  }

  @media (hover: hover) and (pointer: fine) {
    .skip:hover {
      color: var(--accent-hover);
    }
  }

  .close {
    position: absolute;
    top: 10px;
    right: 10px;
    width: 28px;
    height: 28px;
  }

  .scene--info .bubble {
    padding: 16px 44px 16px 20px;
  }

  .text {
    font-size: 17px;
    font-weight: 500;
    line-height: 1.4;
    letter-spacing: -0.01em;
    text-wrap: pretty;
    cursor: grab;
    user-select: none;
  }

  .scene--info .text {
    font-size: 15px;
  }

  .entry {
    display: flex;
    gap: 10px;
    margin-top: 4px;
  }

  input {
    flex: 1;
    min-width: 0;
    height: 44px;
    padding: 0 14px;
    font-size: 15px;
    border: 1px solid var(--line-strong);
    border-radius: var(--r-control);
    background: var(--bg);
    transition:
      border-color 140ms var(--ease),
      box-shadow 140ms var(--ease);
  }

  input::placeholder {
    color: var(--muted);
    opacity: 1;
  }

  input:focus {
    outline: none;
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--accent-tint);
  }

  .entry .btn {
    padding: 0 16px;
  }

  .failed {
    font-size: 13px;
    line-height: 1.3;
    color: var(--off);
  }

  @keyframes hop {
    from {
      opacity: 0;
      transform: translateY(18px) scale(0.96);
    }
  }

  @keyframes pop {
    from {
      opacity: 0;
      transform: translateY(6px) scale(0.96);
    }
  }
</style>
