// The apps setup connects to, as people know them. Some are two things `connect` sets up
// (Cursor's agent hooks and the extension in Cursor): `parts` are the names it prints, `conn`
// the ids `/v1/connections` uses for them, in the same order.

export interface Tool {
  id: string;
  name: string;
  icon: string;
  parts: string[];
  conn: string[];
  /** What Byte says when you poke it (the landing page's lines). */
  line: string;
  /** The step only you can take, for a tool that says it needs you. */
  ask?: string;
}

export const tools: Tool[] = [
  { id: 'claude', name: 'Claude Code', icon: 'claude-icon.svg', parts: ['Claude Code'], conn: ['claude_code'], line: 'You’re absolutely right!' },
  {
    id: 'codex', name: 'Codex', icon: 'openai-icon.svg', parts: ['Codex'], conn: ['codex'], line: 'It says it’s done. Let’s check.',
    ask: 'Trust Hindsight’s hooks in Codex: Settings > Hooks, or type /hooks.'
  },
  { id: 'cursor', name: 'Cursor', icon: 'cursor-icon.svg', parts: ['Cursor agent', 'Cursor'], conn: ['cursor_agent', 'cursor_editor'], line: 'Tab, tab, tab, tab, tab.' },
  { id: 'vscode', name: 'VS Code', icon: 'visual-studio-code.svg', parts: ['VS Code'], conn: ['vscode'], line: '47 extensions. One more won’t hurt.' },
  { id: 'copilot', name: 'Copilot', icon: 'github.svg', parts: ['Copilot'], conn: ['copilot'], line: 'It finished my sentence before I' },
  { id: 'antigravity', name: 'Antigravity', icon: 'antigravity.svg', parts: ['Antigravity agent', 'Antigravity'], conn: ['antigravity_agent', 'antigravity_editor'], line: 'Weird, this one still falls.' },
  { id: 'gemini', name: 'Gemini CLI', icon: 'gemini.svg', parts: ['Gemini CLI'], conn: ['gemini_cli'], line: 'Ooh, shiny.' },
  { id: 'opencode', name: 'OpenCode', icon: 'opencode-icon.svg', parts: ['OpenCode'], conn: ['opencode'], line: 'Open source. I read all of it. Kidding.' },
  {
    id: 'zed', name: 'Zed', icon: 'zedindustries.svg', parts: ['Zed'], conn: ['zed_agent'], line: 'Blink and it’s open.',
    ask: 'Its agent counts. Your typing needs our extension, which isn’t in Zed’s store yet.'
  },
  { id: 'pi', name: 'Pi', icon: 'pi-code.svg', parts: ['Pi'], conn: ['pi'], line: '3.14159265… okay, I’ll stop.' },
  { id: 'qwen', name: 'Qwen Code', icon: 'qwen-icon.svg', parts: ['Qwen Code'], conn: ['qwen_code'], line: 'However I say it, I’m saying it wrong.' },
  { id: 'kimi', name: 'Kimi Code', icon: 'kimi-icon.svg', parts: ['Kimi Code'], conn: ['kimi_code'], line: 'Long memory. Remembers my birthday.' },
  { id: 'cline', name: 'Cline', icon: 'cline-icon.svg', parts: ['Cline'], conn: ['cline'], line: 'Asks before touching things. Polite.' },
  { id: 'kilo', name: 'Kilo Code', icon: 'kilo.svg', parts: ['Kilo Code'], conn: ['kilo_code'], line: 'That’s a thousand codes.' },
  { id: 'jetbrains', name: 'JetBrains IDEs', icon: 'jetbrains-icon.svg', parts: ['JetBrains IDEs'], conn: ['jetbrains_editor'], line: 'Indexing. See you tomorrow.' },
  { id: 'devin', name: 'Devin', icon: 'devin.svg', parts: ['Devin', 'Windsurf'], conn: ['devin_editor', 'windsurf_editor'], line: 'Is Devin in this meeting?' },
  { id: 'vscodium', name: 'VSCodium', icon: 'vscodium.svg', parts: ['VSCodium'], conn: ['vscodium_editor'], line: 'VS Code in a trench coat.' },
  { id: 'neovim', name: 'Neovim', icon: 'neovim.svg', parts: ['Neovim'], conn: ['neovim_editor'], line: 'Wait, let me show you my config.' },
  { id: 'vim', name: 'Vim', icon: 'vim.svg', parts: ['Vim'], conn: ['vim_editor'], line: 'I went in once. Still can’t get out.' },
  { id: 'sublime', name: 'Sublime Text', icon: 'sublimetext-icon.svg', parts: ['Sublime Text'], conn: ['sublime_editor'], line: 'Unregistered since 2013.' }
];

/** `ask`: it needs you. `stuck`: it couldn't be connected. */
export type TileState = 'connecting' | 'done' | 'ask' | 'stuck';
export type Tile = Tool & { state: TileState; detail: string | null };
