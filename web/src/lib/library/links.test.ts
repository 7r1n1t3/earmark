import { describe, expect, it } from 'vitest';
import type { Item } from '$lib/types/Item';
import { linkRow, parseLinks, safeUrl } from './links';

function entry(changes: Partial<Item> = {}): Item {
  return {
    id: 'i',
    group_id: 'g',
    added_by: 'u',
    kind: 'entry',
    type: 'Album',
    title: 'Kind of Blue',
    artist: 'Miles Davis',
    year: 1959,
    mbid: null,
    entity: null,
    cover_url: null,
    created_at: '2026-12-26T10:00:00Z',
    links: [],
    comments: [],
    file: null,
    ...changes
  };
}

describe('links', () => {
  it('are only http and https', () => {
    expect(safeUrl('https://example.com/a')).toBe('https://example.com/a');
    expect(safeUrl('javascript:alert(1)')).toBeNull();
    expect(safeUrl('data:text/html,x')).toBeNull();
    expect(safeUrl('not a url')).toBeNull();
  });

  it('offer a search on each service without a direct link', () => {
    const { direct, search } = linkRow(
      entry({
        links: [
          { label: 'Spotify', url: 'https://open.spotify.com/album/1', direct: true },
          { label: 'Deezer', url: 'https://www.deezer.com/search/old', direct: false },
          { label: 'Bad', url: 'javascript:alert(1)', direct: true }
        ]
      })
    );
    expect(direct.map((l) => l.label)).toEqual(['Spotify']);
    expect(search.map((l) => l.label)).toEqual([
      'Apple Music',
      'YouTube Music',
      'Deezer',
      'Tidal',
      'Bandcamp',
      'RYM'
    ]);
    expect(search[2].url).toBe('https://www.deezer.com/search/Miles%20Davis%20Kind%20of%20Blue');
    expect(search[5].url).toContain('searchtype=l&');
    expect(linkRow(entry({ type: 'Song' })).search.at(-1)!.url).toContain('searchtype=z&');
  });

  it('are read from one per line, keeping the labels they had', () => {
    const before = [{ label: 'My page', url: 'https://example.com/a', direct: true }];
    expect(parseLinks(' https://example.com/a\n\nhttps://youtu.be/x ', before)).toEqual([
      { url: 'https://example.com/a', label: 'My page', direct: true },
      { url: 'https://youtu.be/x', direct: true }
    ]);
    expect(parseLinks('https://ok.example ftp://no.example', [])).toBeNull();
    expect(parseLinks('  ', [])).toEqual([]);
  });
});
