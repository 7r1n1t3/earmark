import { describe, expect, it } from 'vitest';
import type { Group } from '$lib/types/Group';
import { branch, colorOf, flatten, path } from './tree';

function group(id: string, parent_id: string | null, name: string): Group {
  return { id, parent_id, name, color: null, effective_color: null, note: '', role: 'owner' };
}

const groups = [
  group('rock', null, 'Rock'),
  group('jazz', null, 'Jazz'),
  group('bop', 'jazz', 'Bop'),
  group('cool', 'jazz', 'Cool'),
  group('hard', 'bop', 'Hard bop')
];

const names = (list: Group[]) => list.map((g) => g.name);

describe('the group tree', () => {
  it('is listed depth first, siblings by name', () => {
    expect(flatten(groups).map((row) => `${row.depth} ${row.group.name}`)).toEqual([
      '0 Jazz',
      '1 Bop',
      '2 Hard bop',
      '1 Cool',
      '0 Rock'
    ]);
  });

  it('gives a branch and the path to a group', () => {
    expect(names(branch(groups, 'bop'))).toEqual(['Bop', 'Hard bop']);
    expect(names(path(groups, 'hard'))).toEqual(['Jazz', 'Bop', 'Hard bop']);
    expect(branch(groups, 'gone')).toEqual([]);
  });

  it('colours a group without one grey', () => {
    expect(colorOf(groups[0])).toBe('#8b8d98');
    expect(colorOf({ ...groups[0], effective_color: '#e5484d' })).toBe('#e5484d');
    expect(colorOf(undefined)).toBe('#8b8d98');
  });
});
