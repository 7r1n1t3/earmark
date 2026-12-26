// How the facts of an item are written.
import { getLocale } from '$lib/i18n';
import { m } from '$lib/paraglide/messages.js';
import type { Item } from '$lib/types/Item';
import type { Role } from '$lib/types/Role';

export function duration(seconds: number): string {
  if (!Number.isFinite(seconds)) return '';
  const s = Math.round(seconds);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

export function date(iso: string): string {
  return new Intl.DateTimeFormat(getLocale(), { dateStyle: 'medium' }).format(new Date(iso));
}

export function percent(fraction: number): string {
  return new Intl.NumberFormat(getLocale(), { style: 'percent' }).format(fraction);
}

/** What a custom entry can be; the value is what is stored. */
export const entryTypes: Record<string, () => string> = {
  Album: m.type_album,
  EP: m.type_ep,
  Single: m.type_single,
  Song: m.type_song,
  Mixtape: m.type_mixtape,
  Other: m.type_other
};

/** The types of the form are translated; a file's or the catalogue's is data. */
export function typeName(item: Item): string {
  const ours = item.kind === 'entry' && !item.mbid && Object.hasOwn(entryTypes, item.type);
  return ours ? entryTypes[item.type]() : item.type;
}

export function roleName(role: Role): string {
  return role === 'owner' ? '' : role === 'editor' ? m.role_editor() : m.role_reader();
}

/** Artist, year, type and length, as far as they are known. */
export function subtitle(item: Item): string {
  const length = item.file?.duration;
  return [item.artist, item.year, typeName(item), length == null ? '' : duration(length)]
    .filter(Boolean)
    .join(' · ');
}
