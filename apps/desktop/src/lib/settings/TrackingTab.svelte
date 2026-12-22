<script lang="ts">
  import { formatClock, setSettings, snoozeByte, type Settings } from '#lib/api.ts';
  import { live, loadHistory, refresh } from '#lib/live.svelte.ts';
  import { preview, reachable } from './account.svelte';
  import SummaryPicker from './SummaryPicker.svelte';

  const canAct = $derived(reachable());
  const status = $derived(live.inApp ? live.status : null);

  // ---- Byte ----
  let snoozing = $state<number | null>(null);
  const snoozedUntil = $derived.by(() => {
    const until = status?.snoozed_until ? new Date(status.snoozed_until) : null;
    return until && until.getTime() > Date.now() ? formatClock(until) : null;
  });

  async function snooze(minutes: number) {
    if (preview) return;
    snoozing = minutes;
    try {
      await snoozeByte(minutes);
      await refresh();
    } finally {
      snoozing = null;
    }
  }

  // ---- plan price and summaries ----
  let previewSettings = $state<Settings>({ plan_monthly_usd: 20, summaries: true, upload_pictures: true, summary_agent: null });
  const settings = $derived(
    preview ? previewSettings : (live.history?.settings ?? { plan_monthly_usd: null, summaries: true, upload_pictures: true, summary_agent: null })
  );
  let planInput = $state('');
  let planTouched = $state(false);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let planSaved = $state(false);
  const planShown = $derived(planTouched ? planInput : settings.plan_monthly_usd === null ? '' : String(settings.plan_monthly_usd));

  async function save(next: Settings) {
    if (preview) {
      previewSettings = next;
      planTouched = false;
      return;
    }
    saving = true;
    error = null;
    try {
      await setSettings(next);
      await loadHistory();
      planTouched = false;
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
  }

  async function savePlan(e: SubmitEvent) {
    e.preventDefault();
    const raw = planInput.trim().replace(/^\$/, '');
    if (raw === '') return save({ ...settings, plan_monthly_usd: null });
    const v = Number(raw);
    if (!Number.isFinite(v) || v < 0 || v > 10000) {
      error = 'Write what you pay each month in dollars, like 20.';
      return;
    }
    await save({ ...settings, plan_monthly_usd: v });
    if (!error) {
      planSaved = true;
      setTimeout(() => (planSaved = false), 1600);
    }
  }
</script>

<div class="st-stack">
  <section class="st-group" aria-labelledby="byte-h">
    <h2 id="byte-h" class="st-group-title">Byte</h2>
    <div class="st-card st-card--rows">
      <div class="st-row">
        <div class="st-row-text">
          <span class="st-label" id="snooze-label">Snooze check-ins</span>
          {#if snoozedUntil}<span class="st-hint">Quiet until {snoozedUntil}</span>{/if}
        </div>
        <div class="st-control">
          <div class="segmented" role="group" aria-labelledby="snooze-label">
            {#each [30, 60, 120] as m (m)}
              <button type="button" aria-pressed="false" onclick={() => snooze(m)} disabled={snoozing !== null || !canAct}>
                {snoozing === m ? '…' : m < 60 ? `${m} min` : `${m / 60} h`}
              </button>
            {/each}
          </div>
        </div>
      </div>
    </div>
  </section>

  <section class="st-group" aria-labelledby="numbers-h">
    <h2 id="numbers-h" class="st-group-title">Dashboard</h2>
    <div class="st-card st-card--rows">
      <form class="st-row" onsubmit={savePlan}>
        <div class="st-row-text">
          <label class="st-label" for="plan">AI subscriptions, per month</label>
          <span class="st-hint">Everything you pay for agents together, like Claude, ChatGPT or Cursor. Weighed against what they use at API prices.</span>
        </div>
        <div class="st-control">
          <span class="st-input plan">
            <span class="st-prefix" aria-hidden="true">$</span>
            <input
              id="plan"
              class="mono"
              inputmode="decimal"
              placeholder="20"
              autocomplete="off"
              value={planShown}
              oninput={(e) => { planTouched = true; planSaved = false; planInput = e.currentTarget.value; }}
            />
          </span>
          <button class="btn" type="submit" disabled={saving || !planTouched}>{planSaved ? 'Saved' : 'Save'}</button>
        </div>
      </form>

      <div class="st-row">
        <div class="st-row-text">
          <span class="st-label" id="summaries-label">Day summaries</span>
          <span class="st-hint">The agent you pick sums up what you got done each day.</span>
        </div>
        <div class="st-control">
          <SummaryPicker {settings} labelledby="summaries-label" disabled={saving} onchange={(patch) => save({ ...settings, ...patch })} />
        </div>
      </div>

      {#if error}<p class="st-status st-status--error" role="alert">{error}</p>{/if}
    </div>
  </section>
</div>

<style>
  .plan {
    width: 120px;
    min-height: 44px;
  }

  .plan input {
    height: 42px;
  }
</style>
