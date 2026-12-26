import type { Group } from '$lib/types/Group';

/** For a group without a colour, its ancestors' included. */
const GREY = '#8b8d98';

export function colorOf(group: Group | undefined): string {
  return group?.effective_color ?? GREY;
}

function children(groups: Group[], parent: string | null): Group[] {
  return groups
    .filter((group) => group.parent_id === parent)
    .sort((a, b) => a.name.localeCompare(b.name));
}

/** Every group below `parent`, depth first, with how deep it sits. */
export function flatten(
  groups: Group[],
  parent: string | null = null,
  depth = 0
): { group: Group; depth: number }[] {
  return children(groups, parent).flatMap((group) => [
    { group, depth },
    ...flatten(groups, group.id, depth + 1)
  ]);
}

/** The group and everything under it. */
export function branch(groups: Group[], id: string): Group[] {
  const top = groups.find((group) => group.id === id);
  return top ? [top, ...flatten(groups, id).map((row) => row.group)] : [];
}

/** From the top down to the group. */
export function path(groups: Group[], id: string | null): Group[] {
  const group = groups.find((g) => g.id === id);
  return group ? [...path(groups, group.parent_id), group] : [];
}
