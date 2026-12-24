// Whether the tab you're in is a preview of your site, which is Testing. No `vscode` import.

/** The previews that show a running site: older VS Codes' Simple Browser and the Live Preview
 *  extension. Not Markdown previews and other webviews (an agent's chat is one too). VS Code
 *  puts a prefix before the name the extension gave. */
const PREVIEWS = ['simpleBrowser.view', 'browserPreview'];

export function isPreview(viewType: string): boolean {
  return PREVIEWS.includes(viewType.replace(/^mainThreadWebview-/, ''));
}

/** What VS Code calls a tab whose page has no title yet: the page's address. */
const LOCAL = /^(localhost|[a-z0-9-]+\.localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1?\])(:\d+)?$/i;
const ADDRESS = /^([a-z0-9-]+\.)+[a-z0-9-]+(:\d+)?$/i;

/** A tab that opens this soon after one closed may be the same, moved. */
const MOVE_MS = 2_000;

/** Tabs of VS Code's own browser that show a page of this computer's own. An extension is told
 *  nothing about such a tab but its label, as with Settings or Welcome. But the label is the
 *  page's address until its title has loaded, and nothing else is called `localhost:5173`. */
export class LocalPages {
  /** With their labels now. */
  private tabs = new Map<object, string>();
  private closed: { label: string; at: number } | undefined;

  /** A tab of no known kind opened. Moved to another group, it's a new one with the title it
   *  had, opened just before or after the old one closes. */
  opened(tab: object, label: string, at: number): void {
    const moved =
      (this.closed?.label === label && at - this.closed.at < MOVE_MS) || [...this.tabs.values()].includes(label);
    if (moved) {
      this.tabs.set(tab, label);
    }
    this.changed(tab, label);
  }

  /** A tab of no known kind changed. */
  changed(tab: object, label: string): void {
    if (LOCAL.test(label)) {
      this.tabs.set(tab, label);
    } else if (ADDRESS.test(label)) {
      this.tabs.delete(tab); // It went on to another site.
    } else if (this.tabs.has(tab)) {
      this.tabs.set(tab, label);
    }
  }

  gone(tab: object, at: number): void {
    const label = this.tabs.get(tab);
    if (label !== undefined) {
      this.closed = { label, at };
      this.tabs.delete(tab);
    }
  }

  has(tab: object): boolean {
    return this.tabs.has(tab);
  }
}

/** The daemon forgets a preview it hasn't heard of for 90 seconds. */
export const REPEAT_MS = 30_000;

/** Decides when to tell the daemon: on a change, and now and then while one is open. */
export class PreviewWatch {
  private open = false;
  private saidAt = 0;

  /** Whether to say `open` now. */
  due(open: boolean, at: number): boolean {
    if (open === this.open && !(open && at - this.saidAt >= REPEAT_MS)) {
      return false;
    }
    this.open = open;
    this.saidAt = at;
    return true;
  }
}
