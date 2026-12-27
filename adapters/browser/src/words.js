/** What the popup says, which Byte says it (`byte/<mood>.png`), and the project testing this
 *  page counts for, if it does. */
export function words({ state, page, project }) {
  if (state === 'off') return { mood: 'dumb', text: "Hindsight isn't running" };
  if (state !== 'ok') return { mood: 'nerd', text: 'Update Hindsight to use this extension' };
  if (!page) return { mood: 'wave', text: "This page isn't on your computer" };
  if (!project) return { mood: 'nerd', text: 'Work on a project first, then test it here' };
  return { mood: 'happy', text: 'Testing', project };
}
