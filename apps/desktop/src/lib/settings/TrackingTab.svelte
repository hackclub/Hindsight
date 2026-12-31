<script lang="ts">
  import type { Settings } from '#lib/api.ts';
  import { change, current, ready } from '#lib/setup/settings.svelte.ts';
  import SummaryPicker from './SummaryPicker.svelte';

  // ---- plan price and summaries ----
  const settings = $derived(current());
  const canChange = $derived(ready());
  let planInput = $state('');
  let planTouched = $state(false);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let planSaved = $state(false);
  const planShown = $derived(planTouched ? planInput : settings.plan_monthly_usd === null ? '' : String(settings.plan_monthly_usd));

  async function save(patch: Partial<Settings>) {
    saving = true;
    error = null;
    try {
      await change(patch);
      // Picking a summary agent leaves a price you're still typing alone.
      if ('plan_monthly_usd' in patch) planTouched = false;
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
  }

  async function savePlan(e: SubmitEvent) {
    e.preventDefault();
    const raw = planInput.trim().replace(/^\$/, '');
    if (raw === '') return save({ plan_monthly_usd: null });
    const v = Number(raw);
    if (!Number.isFinite(v) || v < 0 || v > 10000) {
      error = 'Write what you pay each month in dollars, like 20.';
      return;
    }
    await save({ plan_monthly_usd: v });
    if (!error) {
      planSaved = true;
      setTimeout(() => (planSaved = false), 1600);
    }
  }
</script>

<div class="st-stack">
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
              disabled={!canChange}
              oninput={(e) => { planTouched = true; planSaved = false; planInput = e.currentTarget.value; }}
            />
          </span>
          <button class="btn" type="submit" disabled={!canChange || saving || !planTouched}>{planSaved ? 'Saved' : 'Save'}</button>
        </div>
      </form>

      <div class="st-row">
        <div class="st-row-text">
          <span class="st-label" id="summaries-label">Day summaries</span>
          <span class="st-hint">The agent you pick sums up what you got done each day.</span>
        </div>
        <div class="st-control">
          <SummaryPicker {settings} labelledby="summaries-label" disabled={!canChange || saving} onchange={save} />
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
