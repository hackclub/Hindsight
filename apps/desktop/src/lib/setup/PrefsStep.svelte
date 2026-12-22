<script lang="ts">
  import { onMount } from 'svelte';
  import { getStartAtLogin, setStartAtLogin } from '#lib/api.ts';
  import { live } from '#lib/live.svelte.ts';
  import { preview } from '#lib/settings/account.svelte.ts';
  import AppearanceTab from '#lib/settings/AppearanceTab.svelte';
  import SummaryPicker from '#lib/settings/SummaryPicker.svelte';
  import type { Settings } from '#lib/api.ts';
  import { next, say } from './flow.svelte';
  import { change, current } from './settings.svelte';

  say('nerd', 'Pick whichever look you like. Light, dark, or let your computer decide.');

  // Settings saved before the history has loaded would overwrite the real ones with defaults.
  const ready = $derived(preview || !!live.history);
  const settings = $derived(current());

  // ---- start at login: null when this build can't (a development build) ----
  let startAtLogin = $state<boolean | null>(null);
  let startBusy = $state(false);

  async function toggleStart() {
    if (startAtLogin === null) return;
    const want = !startAtLogin;
    if (preview) {
      startAtLogin = want;
      return;
    }
    startBusy = true;
    try {
      startAtLogin = await setStartAtLogin(want);
    } catch (e) {
      error = String(e);
    } finally {
      startBusy = false;
    }
  }

  let busy = $state(false);
  let error = $state<string | null>(null);

  async function changeSummaries(patch: Partial<Settings>) {
    busy = true;
    error = null;
    try {
      await change(patch);
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  onMount(() => {
    if (preview) startAtLogin = true;
    else getStartAtLogin().then((on) => (startAtLogin = on)).catch(() => (startAtLogin = null));
  });
</script>

<section class="su-step" aria-labelledby="prefs-h">
  <header class="su-head">
    <h1 id="prefs-h" class="su-title">Make it yours</h1>
    <p class="su-lede">Don’t overthink it. You can change all of this later in Settings.</p>
  </header>

  <div class="su-body">
    <AppearanceTab />

    <section class="st-group" aria-labelledby="work-h">
      <h2 id="work-h" class="st-group-title">Tracking</h2>
      <div class="st-card st-card--rows">
        {#if startAtLogin !== null}
          <div class="st-row">
            <div class="st-row-text">
              <span class="st-label" id="su-login-label">Open when my computer starts</span>
              <span class="st-hint">So you never have to remember to turn it on.</span>
            </div>
            <div class="st-control">
              <button type="button" role="switch" class="st-switch" aria-checked={startAtLogin} aria-labelledby="su-login-label"
                disabled={startBusy} onclick={toggleStart}><span class="knob"></span></button>
            </div>
          </div>
        {/if}

        <div class="st-row">
          <div class="st-row-text">
            <span class="st-label" id="su-sum-label">Daily summaries</span>
            <span class="st-hint">Your agent sums up each day in a few lines.</span>
          </div>
          <div class="st-control">
            <SummaryPicker {settings} labelledby="su-sum-label" disabled={!ready || busy} onchange={changeSummaries} />
          </div>
        </div>

        {#if error}<p class="st-status st-status--error" role="alert">{error}</p>{/if}
      </div>
    </section>
  </div>

  <footer class="su-foot">
    <button class="btn btn--primary" type="button" onclick={next}>Continue</button>
  </footer>
</section>
