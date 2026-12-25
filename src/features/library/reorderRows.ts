function insertMoving(
  ids: readonly string[],
  moving: ReadonlySet<string>,
  rest: readonly string[],
  position: number,
): string[] | null {
  const next = [
    ...rest.slice(0, position),
    ...ids.filter((id) => moving.has(id)),
    ...rest.slice(position),
  ];
  return next.every((id, index) => id === ids[index]) ? null : next;
}

/** Move rows, as one block, to where `activeId` was dropped over `overId`. */
export function moveRowsTo(
  ids: readonly string[],
  moving: ReadonlySet<string>,
  activeId: string,
  overId: string,
): string[] | null {
  const activeIndex = ids.indexOf(activeId);
  const overIndex = ids.indexOf(overId);
  if (activeIndex < 0 || overIndex < 0 || moving.has(overId)) return null;
  const rest = ids.filter((id) => !moving.has(id));
  const position = rest.indexOf(overId) + (activeIndex < overIndex ? 1 : 0);
  return insertMoving(ids, moving, rest, position);
}

/** Move rows, as one block, one place up or down. Null when nothing moves. */
export function moveRowsBy(
  ids: readonly string[],
  moving: ReadonlySet<string>,
  delta: -1 | 1,
): string[] | null {
  const first = ids.findIndex((id) => moving.has(id));
  if (first < 0) return null;
  const rest = ids.filter((id) => !moving.has(id));
  const position = Math.max(0, Math.min(rest.length, first + delta));
  return insertMoving(ids, moving, rest, position);
}
