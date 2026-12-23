<script lang="ts">
  import BrowserInstall from './BrowserInstall.svelte';
  import { next, say } from './flow.svelte';

  let connected = $state(false);

  $effect(() => {
    if (connected) say('happy', 'I’m in! Work on a site, then try it on localhost, and I’ll count that as Testing.');
    else say('nerd', 'I only get to see pages on your own computer. Your browser hides every other site from me.');
  });
</script>

<section class="su-step" aria-labelledby="browser-h">
  <header class="su-head">
    <h1 id="browser-h" class="su-title">Do you make websites?</h1>
    <p class="su-lede">Add Hindsight to Chrome, Edge, Brave or Arc, and trying out your site on localhost counts too.</p>
  </header>

  <div class="su-body">
    <div class="st-card st-card--rows">
      <BrowserInstall bind:connected />
    </div>
  </div>

  <footer class="su-foot">
    {#if connected}
      <button class="btn btn--primary" type="button" onclick={next}>Continue</button>
    {:else}
      <button class="btn btn--primary later" type="button" onclick={next}>Skip for now</button>
    {/if}
  </footer>
</section>

<style>
  .later {
    background: var(--surface);
    color: var(--ink);
  }

  @media (hover: hover) and (pointer: fine) {
    .later:hover {
      background: color-mix(in srgb, var(--surface) 90%, var(--ink));
      color: var(--ink);
    }
  }
</style>
