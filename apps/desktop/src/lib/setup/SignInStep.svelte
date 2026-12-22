<script lang="ts">
  import { onMount } from 'svelte';
  import { daemonInfo, loginCancel, loginOpen, loginStart, loginState, startDaemon, type LoginState } from '#lib/api.ts';
  import { displayName, live, refresh } from '#lib/live.svelte.ts';
  import { account, preview, profile, reachable, signedIn } from '#lib/settings/account.svelte.ts';
  import { next, say } from './flow.svelte';

  const isIn = $derived(signedIn());
  const canAct = $derived(reachable());
  const p = $derived(profile());
  const name = $derived(preview ? (p?.display_name ?? 'Orpheus') : displayName());

  let login = $state<LoginState>({ state: 'idle' });
  let busy = $state(false);
  let error = $state<string | null>(null);
  let pollId: ReturnType<typeof setInterval> | null = null;

  // The tracker gets 12 s to answer. After that setup says it didn't start, why if the app
  // knows, and offers to try again, instead of waiting on "Starting the tracker…" forever.
  let stalled = $state(false);
  let problem = $state<string | null>(null);
  let retrying = $state(false);
  const onWindows = /Windows/i.test(navigator.userAgent);

  const why = async () => (await daemonInfo().catch(() => null))?.problem ?? null;

  $effect(() => {
    if (canAct || !live.inApp || preview) {
      stalled = false;
      return;
    }
    const t = setTimeout(async () => {
      problem = await why();
      stalled = true;
    }, 12_000);
    return () => clearTimeout(t);
  });

  async function retryTracker() {
    retrying = true;
    try {
      await startDaemon().catch(() => false);
      // Give it a moment to open its port.
      await new Promise((r) => setTimeout(r, 2500));
      await refresh();
      if (!reachable()) problem = await why();
    } finally {
      retrying = false;
    }
  }

  // What Byte says follows where the sign in stands.
  $effect(() => {
    if (isIn) say('happy', name ? `Nice to meet you, ${name}! You’re signed in.` : 'Nice to meet you! You’re signed in.');
    else if (!canAct && stalled) say('dumb', 'Uh oh, the tracker won’t start. Try again, and if it still won’t, send the log to whoever gave you Hindsight.');
    else if (!canAct) say('dumb', 'Give me a second, the tracker is still waking up.');
    else if (error) say('dumb', 'Hmm, that didn’t work. Want to try again?');
    else if (login.state === 'waiting') say('nerd', 'Your browser should be open now. Make sure it shows the same code as here, then hit approve.');
    else say('nerd', 'Click the blue button and your browser will open. Sign in to Hack Club there and approve this computer.');
  });

  function stopPolling() {
    if (pollId) clearInterval(pollId);
    pollId = null;
  }

  function pollLogin() {
    stopPolling();
    pollId = setInterval(async () => {
      try {
        const s = await loginState();
        login = s;
        if (s.state === 'waiting') return;
        stopPolling();
        if (s.state === 'failed') error = s.error;
        await refresh();
      } catch {
        // the daemon restarting: try again on the next tick
      }
    }, 2000);
  }

  async function signIn() {
    busy = true;
    error = null;
    if (preview) {
      login = { state: 'waiting', user_code: 'BCDF-2468', verification_uri: '', expires_at: new Date(Date.now() + 15 * 60_000).toISOString() };
      busy = false;
      setTimeout(() => {
        if (login.state !== 'waiting') return;
        login = { state: 'idle' };
        account.previewSignedIn = true;
      }, 4000);
      return;
    }
    try {
      login = await loginStart();
      pollLogin();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function cancel() {
    stopPolling();
    login = { state: 'idle' };
    if (!preview) await loginCancel().catch(() => {});
  }

  let pictureFailed = $state(false);

  onMount(() => {
    if (!preview) {
      // A sign in already under way (started from Settings, or before a restart) carries on.
      loginState()
        .then((s) => {
          login = s;
          if (s.state === 'waiting') pollLogin();
        })
        .catch(() => {});
    }
    return stopPolling;
  });
</script>

<section class="su-step" aria-labelledby="signin-h">
  <header class="su-head">
    <h1 id="signin-h" class="su-title">First, let’s sign you in</h1>
    <p class="su-lede">Hindsight uses your Hack Club account, so your hours are saved and show up on every computer you use.</p>
  </header>

  <div class="su-body">
    {#if isIn}
      <div class="who st-card">
        <span class="avatar" aria-hidden="true">
          {#if p?.avatar_url && !pictureFailed}
            <img src={p.avatar_url} alt="" width="56" height="56" referrerpolicy="no-referrer" onerror={() => (pictureFailed = true)} />
          {:else}
            {(name ?? '?').slice(0, 1).toUpperCase()}
          {/if}
        </span>
        <div class="who-text">
          <span class="who-name">{name ?? 'Signed in'}</span>
          {#if p}<span class="st-hint mono">@{p.username}</span>{/if}
        </div>
        <svg class="tick" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5" /></svg>
      </div>
    {:else if login.state === 'waiting'}
      <div class="code-card st-card" role="group" aria-labelledby="code-h">
        <p id="code-h" class="st-label">Your sign-in code</p>
        <p class="code mono" aria-label="Sign-in code {login.user_code.split('').join(' ')}">{login.user_code}</p>
        <p class="waiting" role="status"><span class="spinner" aria-hidden="true"></span>Waiting for you to approve it in your browser…</p>
        <div class="st-panel-actions code-actions">
          <button class="btn btn--sm" type="button" onclick={() => (preview ? null : loginOpen())}>Open the page again</button>
          <button class="btn btn--quiet btn--sm" type="button" onclick={cancel}>Cancel</button>
        </div>
      </div>
    {:else}
      <div class="center">
        <button class="btn btn--primary btn--big" type="button" disabled={!canAct || busy} onclick={signIn}>
          {busy ? 'Opening your browser…' : 'Sign in with Hack Club'}
        </button>
      </div>
    {/if}

    {#if error && !isIn}<p class="st-status st-status--error" role="alert">{error}</p>{/if}
    {#if !isIn && !canAct && live.inApp}
      {#if stalled}
        <div class="stalled" role="alert">
          <p class="st-status st-status--error">{problem ?? 'The tracker didn’t start.'}</p>
          {#if onWindows}
            <p class="st-hint">Its log is in <code class="mono">%LOCALAPPDATA%\hackclub\hindsight\data\daemon.log</code></p>
          {/if}
          <button class="btn btn--sm" type="button" disabled={retrying} onclick={retryTracker}>{retrying ? 'Starting…' : 'Try again'}</button>
        </div>
      {:else}
        <p class="st-status" role="status">Starting the tracker…</p>
      {/if}
    {/if}
  </div>

  <!-- Signing in is the one step nobody can skip: nothing counts without an account. -->
  {#if isIn}
    <footer class="su-foot">
      <button class="btn btn--primary" type="button" onclick={next}>Continue</button>
    </footer>
  {/if}
</section>

<style>
  .center {
    display: flex;
    justify-content: center;
  }

  .stalled {
    display: grid;
    justify-items: center;
    gap: var(--s-2);
    text-align: center;
  }

  .stalled code {
    font-size: 12px;
    user-select: all;
    overflow-wrap: anywhere;
  }

  .btn--big {
    width: 100%;
    max-width: 320px;
    min-height: 52px;
    padding: 0 28px;
    font-size: 16px;
  }

  .who {
    flex-direction: row;
    align-items: center;
    gap: var(--s-4);
    animation: rise 320ms var(--ease-enter) both;
  }

  .avatar {
    display: grid;
    place-items: center;
    width: 56px;
    height: 56px;
    flex-shrink: 0;
    border-radius: 50%;
    background: var(--ink);
    color: var(--bg);
    font-size: 22px;
    font-weight: 600;
    overflow: hidden;
  }

  .avatar img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  .who-text {
    flex: 1;
    min-width: 0;
    display: grid;
    gap: 2px;
  }

  .who-name {
    font-size: 20px;
    font-weight: 600;
    letter-spacing: -0.02em;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .tick {
    width: 28px;
    height: 28px;
    flex-shrink: 0;
    padding: 5px;
    border-radius: 50%;
    background: var(--ok);
    color: #fff;
  }

  .code-card {
    align-items: center;
    gap: var(--s-3);
    text-align: center;
    animation: rise 320ms var(--ease-enter) both;
  }

  .code {
    font-size: 44px;
    font-weight: 500;
    letter-spacing: 0.14em;
    line-height: 1.15;
  }

  .code-actions {
    justify-content: center;
  }

  .waiting {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 14px;
    color: var(--muted);
  }

  .spinner {
    width: 14px;
    height: 14px;
    flex-shrink: 0;
    border-radius: 50%;
    border: 2px solid var(--faint);
    border-top-color: var(--accent);
    animation: spin 900ms linear infinite;
  }

  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }

  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(6px);
    }
  }
</style>
