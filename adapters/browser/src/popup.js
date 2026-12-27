import { words } from './words.js';

const { mood, text, project } = words(await chrome.runtime.sendMessage('status'));
document.getElementById('byte').src = `../byte/${mood}.png`;
document.getElementById('text').textContent = text;
if (project) {
  const name = document.getElementById('project');
  name.textContent = project;
  name.title = project; // A long one is cut off.
}
document.body.className = project ? 'known on' : 'known';
