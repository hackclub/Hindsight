// Which page of this computer's own an address is, if it's one.

const LOCAL = /^(?:localhost|.+\.localhost|127\.0\.0\.1)$/;

/** The port and path, without what follows `?` or `#`. `null` for any other page. */
export function localPage(address) {
  let url;
  try {
    url = new URL(address);
  } catch {
    return null;
  }
  const web = url.protocol === 'http:' || url.protocol === 'https:';
  if (!web || !LOCAL.test(url.hostname)) return null;
  const port = Number(url.port) || (url.protocol === 'https:' ? 443 : 80);
  return { port, path: url.pathname };
}
