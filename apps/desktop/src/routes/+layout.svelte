<script lang="ts">
  import '../app.css';
  import { onMount } from 'svelte';
  import { watchTheme } from '#lib/theme.svelte.ts';

  let { children } = $props();

  // Every window (dashboard and Byte popup) follows Settings > Appearance and the system.
  onMount(watchTheme);
</script>

{@render children()}
