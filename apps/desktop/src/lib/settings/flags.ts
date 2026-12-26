// pictures rather than emoji characters, since windows has no flag emoji
// no-inline: vite would otherwise put the small ones in the script as data urls
const files = import.meta.glob<string>('/node_modules/@discordapp/twemoji/dist/svg/1f1??-1f1??.svg', {
  query: '?url&no-inline',
  import: 'default',
  eager: true
});

const byName = new Map(Object.entries(files).map(([path, url]) => [path.slice(path.lastIndexOf('/') + 1, -4), url]));

/** `PL` is `1f1f5-1f1f1.svg`. */
export const flagUrl = (code: string): string | undefined =>
  byName.get([...code].map((c) => (0x1f1e6 + c.charCodeAt(0) - 65).toString(16)).join('-'));
