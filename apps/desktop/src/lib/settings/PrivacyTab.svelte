<script lang="ts">
  import { setProfile } from '#lib/api.ts';
  import { change, current, ready } from '#lib/setup/settings.svelte.ts';
  import { keepProfile, preview, profile, reachable, signedIn, wait } from './account.svelte';

  const p = $derived(profile());
  const isIn = $derived(signedIn());
  const canAct = $derived(reachable());

  // ---- public stats and the leaderboard: two choices, each its own field ----
  type Share = 'public_profile' | 'on_leaderboard';
  let shareBusy = $state(false);
  let shareError = $state<{ field: Share; text: string } | null>(null);

  async function toggleShare(field: Share) {
    if (!p) return;
    const change = { [field]: !p[field] };
    shareBusy = true;
    shareError = null;
    try {
      if (preview) {
        await wait(300);
        keepProfile({ ...p, ...change });
      } else {
        keepProfile(await setProfile(change));
      }
    } catch (e) {
      shareError = { field, text: String(e) };
    } finally {
      shareBusy = false;
    }
  }

  // ---- snapshot pictures ----
  const settings = $derived(current());
  const canChange = $derived(ready());
  let picturesBusy = $state(false);
  let picturesError = $state<string | null>(null);

  async function togglePictures() {
    picturesBusy = true;
    picturesError = null;
    try {
      await change({ upload_pictures: !settings.upload_pictures });
    } catch (e) {
      picturesError = String(e);
    } finally {
      picturesBusy = false;
    }
  }
</script>

<div class="st-stack">
  <section class="st-group" aria-labelledby="share-h">
    <h2 id="share-h" class="st-group-title">Who sees what</h2>
    <div class="st-card st-card--rows">
      {#if isIn}
        <div class="st-row">
          <div class="st-row-text">
            <span class="st-label" id="public-label">Public stats</span>
            <span class="st-hint" id="public-hint">{#if p}Anyone can see your hours at <span class="mono">@{p.username}</span>.{:else}Anyone can see your hours.{/if}</span>
          </div>
          <div class="st-control">
            <button type="button" role="switch" class="st-switch" aria-checked={p?.public_profile ?? false} aria-labelledby="public-label" aria-describedby="public-hint"
              disabled={!p || shareBusy || !canAct} onclick={() => toggleShare('public_profile')}><span class="knob"></span></button>
          </div>
        </div>
        {#if shareError?.field === 'public_profile'}<p class="st-status st-status--error" role="alert">{shareError.text}</p>{/if}

        <div class="st-row">
          <div class="st-row-text">
            <span class="st-label" id="board-label">Leaderboard</span>
            <span class="st-hint" id="board-hint">Everyone signed in sees your name, picture, time and tokens on the <a href="/leaderboard">leaderboard</a>.</span>
          </div>
          <div class="st-control">
            <button type="button" role="switch" class="st-switch" aria-checked={p?.on_leaderboard ?? false} aria-labelledby="board-label" aria-describedby="board-hint"
              disabled={!p || shareBusy || !canAct} onclick={() => toggleShare('on_leaderboard')}><span class="knob"></span></button>
          </div>
        </div>
        {#if shareError?.field === 'on_leaderboard'}<p class="st-status st-status--error" role="alert">{shareError.text}</p>{/if}
      {/if}

      <div class="st-row">
        <div class="st-row-text">
          <span class="st-label" id="pictures-label">Upload snapshot pictures</span>
          <span class="st-hint" id="pictures-hint">Off, only proof of each picture leaves this computer.</span>
        </div>
        <div class="st-control">
          <button type="button" role="switch" class="st-switch" aria-checked={settings.upload_pictures} aria-labelledby="pictures-label" aria-describedby="pictures-hint"
            disabled={!canChange || picturesBusy} onclick={togglePictures}><span class="knob"></span></button>
        </div>
      </div>
      {#if picturesError}<p class="st-status st-status--error" role="alert">{picturesError}</p>{/if}
    </div>
  </section>
</div>
