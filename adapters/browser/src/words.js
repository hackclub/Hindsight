/** What the popup says, and whether testing this page counts. */
export function words({ state, page, project }) {
  if (state === 'off') return { on: false, text: "Hindsight isn't running" };
  if (state !== 'ok') return { on: false, text: 'Update Hindsight to use this extension' };
  if (!page) return { on: false, text: "This page isn't on your computer" };
  if (!project) return { on: false, text: 'Work on a project first, then test it here' };
  return { on: true, text: `Testing ${project}` };
}
