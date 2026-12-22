<script lang="ts">
  import { setProfile } from '#lib/api.ts';
  import { live } from '#lib/live.svelte.ts';
  import { keepProfile, preview, profile, reachable, signedIn, wait } from '#lib/settings/account.svelte.ts';
  import { next, say } from './flow.svelte';
  import { change, current } from './settings.svelte';

  say('agent', 'You decide what you share. You can change all of this later, under Privacy in Settings.');

  const p = $derived(profile());
  const isIn = $derived(signedIn());
  const canAct = $derived(reachable());
  const ready = $derived(preview || !!live.history);
  const settings = $derived(current());

  let shareBusy = $state(false);
  let picturesBusy = $state(false);
  let error = $state<string | null>(null);

  // Public stats and the leaderboard: two choices, each its own field.
  async function toggleShare(field: 'public_profile' | 'on_leaderboard') {
    if (!p) return;
    const change = { [field]: !p[field] };
    shareBusy = true;
    error = null;
    try {
      if (preview) {
        await wait(250);
        keepProfile({ ...p, ...change });
      } else {
        keepProfile(await setProfile(change));
      }
    } catch (e) {
      error = String(e);
    } finally {
      shareBusy = false;
    }
  }

  async function togglePictures() {
    picturesBusy = true;
    error = null;
    try {
      await change({ upload_pictures: !settings.upload_pictures });
    } catch (e) {
      error = String(e);
    } finally {
      picturesBusy = false;
    }
  }
</script>

<section class="su-step" aria-labelledby="privacy-h">
  <header class="su-head">
    <h1 id="privacy-h" class="su-title">Choose what you share</h1>
    <p class="su-lede">Hindsight never takes screenshots on its own. A snapshot only happens when you ask for one.</p>
  </header>

  <div class="su-body">
    <div class="st-card st-card--rows">
      {#if isIn}
        <div class="st-row">
          <div class="st-row-text">
            <span class="st-label" id="su-public-label">Public profile</span>
            <span class="st-hint" id="su-public-hint">
              {#if p}Anyone can see your hours at <span class="mono">@{p.username}</span>.{:else}Anyone can see your hours.{/if}
            </span>
          </div>
          <div class="st-control">
            <button type="button" role="switch" class="st-switch" aria-checked={p?.public_profile ?? false} aria-labelledby="su-public-label"
              aria-describedby="su-public-hint" disabled={!p || shareBusy || !canAct} onclick={() => toggleShare('public_profile')}><span class="knob"></span></button>
          </div>
        </div>

        <div class="st-row">
          <div class="st-row-text">
            <span class="st-label" id="su-board-label">Leaderboard</span>
            <span class="st-hint" id="su-board-hint">Everyone signed in sees your name, picture, time and tokens on the leaderboard.</span>
          </div>
          <div class="st-control">
            <button type="button" role="switch" class="st-switch" aria-checked={p?.on_leaderboard ?? false} aria-labelledby="su-board-label"
              aria-describedby="su-board-hint" disabled={!p || shareBusy || !canAct} onclick={() => toggleShare('on_leaderboard')}><span class="knob"></span></button>
          </div>
        </div>
      {/if}

      <div class="st-row">
        <div class="st-row-text">
          <span class="st-label" id="su-pics-label">Upload snapshot pictures</span>
          <span class="st-hint" id="su-pics-hint">When this is off, only a fingerprint of each picture leaves your computer, never the picture itself.</span>
        </div>
        <div class="st-control">
          <button type="button" role="switch" class="st-switch" aria-checked={settings.upload_pictures} aria-labelledby="su-pics-label"
            aria-describedby="su-pics-hint" disabled={!ready || picturesBusy} onclick={togglePictures}><span class="knob"></span></button>
        </div>
      </div>

      {#if error}<p class="st-status st-status--error" role="alert">{error}</p>{/if}
    </div>
  </div>

  <footer class="su-foot">
    <button class="btn btn--primary" type="button" onclick={next}>Finish setup</button>
  </footer>
</section>
