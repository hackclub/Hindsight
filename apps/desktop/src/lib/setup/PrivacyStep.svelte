<script lang="ts">
  import { setProfile } from '#lib/api.ts';
  import { live } from '#lib/live.svelte.ts';
  import { keepProfile, preview, profile, reachable, signedIn, wait } from '#lib/settings/account.svelte.ts';
  import { next, say } from './flow.svelte';
  import { change, current } from './settings.svelte';

  say('agent', 'Nothing leaves this computer unless you say so. You can find both of these under Privacy in Settings.');

  const p = $derived(profile());
  const isIn = $derived(signedIn());
  const canAct = $derived(reachable());
  const ready = $derived(preview || !!live.history);
  const settings = $derived(current());

  let publicBusy = $state(false);
  let picturesBusy = $state(false);
  let error = $state<string | null>(null);

  async function togglePublic() {
    if (!p) return;
    publicBusy = true;
    error = null;
    try {
      if (preview) {
        await wait(250);
        keepProfile({ ...p, public_profile: !p.public_profile });
      } else {
        keepProfile(await setProfile({ public_profile: !p.public_profile }));
      }
    } catch (e) {
      error = String(e);
    } finally {
      publicBusy = false;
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
              aria-describedby="su-public-hint" disabled={!p || publicBusy || !canAct} onclick={togglePublic}><span class="knob"></span></button>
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
