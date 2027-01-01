// The apps setup connects to, as people know them. Some are two things `connect` sets up
// (Cursor's agent hooks and the extension in Cursor): `parts` are the names it prints, `conn`
// the ids `/v1/connections` uses for them, in the same order.

export interface Tool {
  id: string;
  name: string;
  icon: string;
  parts: string[];
  conn: string[];
  /** The step only you can take, for a tool that says it needs you. Without it, setup shows
   * what `connect` said (Codex's can be in one of several folders). */
  ask?: string;
}

export const tools: Tool[] = [
  { id: 'claude', name: 'Claude Code', icon: 'claude-icon.svg', parts: ['Claude Code'], conn: ['claude_code'] },
  { id: 'codex', name: 'Codex', icon: 'openai-icon.svg', parts: ['Codex'], conn: ['codex'] },
  { id: 'cursor', name: 'Cursor', icon: 'cursor-icon.svg', parts: ['Cursor agent', 'Cursor'], conn: ['cursor_agent', 'cursor_editor'] },
  { id: 'vscode', name: 'VS Code', icon: 'visual-studio-code.svg', parts: ['VS Code'], conn: ['vscode'] },
  { id: 'copilot', name: 'Copilot', icon: 'github.svg', parts: ['Copilot'], conn: ['copilot'] },
  { id: 'antigravity', name: 'Antigravity', icon: 'antigravity.svg', parts: ['Antigravity agent', 'Antigravity'], conn: ['antigravity_agent', 'antigravity_editor'] },
  { id: 'gemini', name: 'Gemini CLI', icon: 'gemini.svg', parts: ['Gemini CLI'], conn: ['gemini_cli'] },
  { id: 'opencode', name: 'OpenCode', icon: 'opencode-icon.svg', parts: ['OpenCode'], conn: ['opencode'] },
  {
    id: 'zed', name: 'Zed', icon: 'zedindustries.svg', parts: ['Zed'], conn: ['zed_agent'],
    ask: 'Its agent counts. Your typing needs our extension, which isn’t in Zed’s store yet.'
  },
  { id: 'pi', name: 'Pi', icon: 'pi-code.svg', parts: ['Pi'], conn: ['pi'] },
  { id: 'qwen', name: 'Qwen Code', icon: 'qwen-icon.svg', parts: ['Qwen Code'], conn: ['qwen_code'] },
  { id: 'kimi', name: 'Kimi Code', icon: 'kimi-icon.svg', parts: ['Kimi Code'], conn: ['kimi_code'] },
  { id: 'cline', name: 'Cline', icon: 'cline-icon.svg', parts: ['Cline'], conn: ['cline'] },
  { id: 'kilo', name: 'Kilo Code', icon: 'kilo.svg', parts: ['Kilo Code'], conn: ['kilo_code'] },
  { id: 'amp', name: 'Amp', icon: 'amp.svg', parts: ['Amp'], conn: ['amp'] },
  { id: 'jetbrains', name: 'JetBrains IDEs', icon: 'jetbrains-icon.svg', parts: ['JetBrains IDEs'], conn: ['jetbrains_editor'] },
  { id: 'devin', name: 'Devin', icon: 'devin.svg', parts: ['Devin', 'Windsurf'], conn: ['devin_editor', 'windsurf_editor'] },
  { id: 'vscodium', name: 'VSCodium', icon: 'vscodium.svg', parts: ['VSCodium'], conn: ['vscodium_editor'] },
  { id: 'neovim', name: 'Neovim', icon: 'neovim.svg', parts: ['Neovim'], conn: ['neovim_editor'] },
  { id: 'vim', name: 'Vim', icon: 'vim.svg', parts: ['Vim'], conn: ['vim_editor'] },
  { id: 'sublime', name: 'Sublime Text', icon: 'sublimetext-icon.svg', parts: ['Sublime Text'], conn: ['sublime_editor'] }
];

/** `ask`: it needs you. `stuck`: it couldn't be connected. */
export type TileState = 'connecting' | 'done' | 'ask' | 'stuck';
export type Tile = Tool & { state: TileState; detail: string | null };
