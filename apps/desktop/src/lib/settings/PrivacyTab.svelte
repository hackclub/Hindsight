<script lang="ts">
  import { setProfile, setSettings, type Settings } from '#lib/api.ts';
  import { live, loadHistory } from '#lib/live.svelte.ts';
  import { keepProfile, preview, profile, reachable, signedIn, wait } from './account.svelte';

  const p = $derived(profile());
  const isIn = $derived(signedIn());
  const canAct = $derived(reachable());

  // ---- public profile ----
  let publicBusy = $state(false);
  let publicError = $state<string | null>(null);

  async function togglePublic() {
    if (!p) return;
    const next = !p.public_profile;
    publicBusy = true;
    publicError = null;
    try {
      if (preview) {
        await wait(300);
        keepProfile({ ...p, public_profile: next });
      } else {
        keepProfile(await setProfile({ public_profile: next }));
      }
    } catch (e) {
      publicError = String(e);
    } finally {
      publicBusy = false;
    }
  }

  // ---- snapshot pictures ----
  let previewSettings = $state<Settings>({ plan_monthly_usd: 20, summaries: true, upload_pictures: true, summary_agent: null });
  const settings = $derived(
    preview ? previewSettings : (live.history?.settings ?? { plan_monthly_usd: null, summaries: true, upload_pictures: true, summary_agent: null })
  );
  let picturesBusy = $state(false);
  let picturesError = $state<string | null>(null);

  async function togglePictures() {
    const next = { ...settings, upload_pictures: !settings.upload_pictures };
    if (preview) {
      previewSettings = next;
      return;
    }
    picturesBusy = true;
    picturesError = null;
    try {
      await setSettings(next);
      await loadHistory();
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
              disabled={!p || publicBusy || !canAct} onclick={togglePublic}><span class="knob"></span></button>
          </div>
        </div>
        {#if publicError}<p class="st-status st-status--error" role="alert">{publicError}</p>{/if}
      {/if}

      <div class="st-row">
        <div class="st-row-text">
          <span class="st-label" id="pictures-label">Upload snapshot pictures</span>
          <span class="st-hint" id="pictures-hint">Off, only proof of each picture leaves this computer.</span>
        </div>
        <div class="st-control">
          <button type="button" role="switch" class="st-switch" aria-checked={settings.upload_pictures} aria-labelledby="pictures-label" aria-describedby="pictures-hint"
            disabled={picturesBusy} onclick={togglePictures}><span class="knob"></span></button>
        </div>
      </div>
      {#if picturesError}<p class="st-status st-status--error" role="alert">{picturesError}</p>{/if}
    </div>
  </section>
</div>
