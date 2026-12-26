// Links out to other services, after docs/reference/prototype.html.
import type { Item } from '$lib/types/Item';
import type { Link } from '$lib/types/Link';

/** The address, if it is one that may be linked to. */
export function safeUrl(address: string): string | null {
  try {
    const url = new URL(address);
    return url.protocol === 'http:' || url.protocol === 'https:' ? url.href : null;
  } catch {
    return null;
  }
}

function searches(item: Item): { label: string; url: string }[] {
  const q = encodeURIComponent([item.artist, item.title].filter(Boolean).join(' '));
  const rym = item.type === 'Song' ? 'z' : 'l';
  return [
    ['Spotify', `https://open.spotify.com/search/${q}`],
    ['Apple Music', `https://music.apple.com/search?term=${q}`],
    ['YouTube Music', `https://music.youtube.com/search?q=${q}`],
    ['Deezer', `https://www.deezer.com/search/${q}`],
    ['Tidal', `https://tidal.com/search?q=${q}`],
    ['Bandcamp', `https://bandcamp.com/search?q=${q}`],
    ['RYM', `https://rateyourmusic.com/search?searchtype=${rym}&searchterm=${q}`]
  ].map(([label, url]) => ({ label, url }));
}

/** An entry's own links, and a search on each service it has none for. */
export function linkRow(item: Item) {
  const direct = item.links.filter((link) => link.direct && safeUrl(link.url));
  const have = new Set(direct.map((link) => link.label));
  return { direct, search: searches(item).filter((link) => !have.has(link.label)) };
}

/**
 * The links typed one per line, or null if one is not a web address. A line
 * that was there before keeps its label; the server names the others.
 */
export function parseLinks(
  text: string,
  before: Link[]
): { url: string; label?: string; direct: true }[] | null {
  const lines = text.split(/\s+/).filter(Boolean);
  if (!lines.every((line) => safeUrl(line))) return null;
  return lines.map((line) => {
    const label = before.find((link) => link.url === line)?.label;
    return { url: line, ...(label === undefined ? {} : { label }), direct: true };
  });
}
