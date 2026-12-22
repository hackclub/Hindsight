import { words } from './words.js';

const { on, text } = words(await chrome.runtime.sendMessage('status'));
document.getElementById('status').textContent = text;
document.getElementById('dot').classList.toggle('on', on);
