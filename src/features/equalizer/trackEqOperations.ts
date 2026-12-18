// Keep previews and final actions ordered even when a modal closes and reopens.
// Recover after failures so one rejected IPC call cannot block future edits.
let pending: Promise<unknown> = Promise.resolve();

export function enqueueTrackEqOperation<T>(
  operation: () => Promise<T>,
): Promise<T> {
  const result = pending.then(operation, operation);
  pending = result.catch(() => undefined);
  return result;
}
