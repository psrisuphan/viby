import type {
  PlaybackProgressPayload,
  PlaybackState,
} from "../../shared/types";

export interface PlaybackCursor {
  generation: number;
  sequence: number;
}

export interface PlaybackSnapshotOrderResult {
  progressAccepted: boolean;
  controlsAccepted: boolean;
}

export interface QueueSnapshotRequest {
  requestId: number;
}

export interface QueueOrderAcceptance {
  applyQueue: boolean;
  applyCursor: boolean;
}

/** Orders queue events and snapshots by the backend's queue revision. */
export class QueueSnapshotOrder {
  private latestRequestId = 0;
  private latestQueueRevision: number | null = null;
  private latestCursorRevision: number | null = null;

  beginRequest(): QueueSnapshotRequest {
    this.latestRequestId += 1;
    return { requestId: this.latestRequestId };
  }

  noteQueueUpdate(revision: number): QueueOrderAcceptance {
    const applyQueue =
      this.latestQueueRevision === null || revision >= this.latestQueueRevision;
    if (applyQueue) this.latestQueueRevision = revision;
    const applyCursor =
      this.latestCursorRevision === null ||
      revision >= this.latestCursorRevision;
    if (applyCursor) this.latestCursorRevision = revision;
    return { applyQueue, applyCursor };
  }

  noteCursorUpdate(revision: number): boolean {
    if (
      this.latestCursorRevision !== null &&
      revision < this.latestCursorRevision
    ) {
      return false;
    }
    this.latestCursorRevision = revision;
    return true;
  }

  acceptSnapshot(
    request: QueueSnapshotRequest,
    revision: number,
  ): QueueOrderAcceptance | null {
    if (request.requestId !== this.latestRequestId) return null;
    const applyQueue =
      this.latestQueueRevision === null || revision >= this.latestQueueRevision;
    if (applyQueue) this.latestQueueRevision = revision;
    const applyCursor =
      this.latestCursorRevision === null ||
      revision >= this.latestCursorRevision;
    if (applyCursor) this.latestCursorRevision = revision;
    return { applyQueue, applyCursor };
  }
}

function cursorOf(payload: PlaybackCursor): PlaybackCursor {
  return { generation: payload.generation, sequence: payload.sequence };
}

function snapshotCursor(snapshot: PlaybackState): PlaybackCursor {
  return {
    generation: snapshot.progress_generation ?? 0,
    sequence: snapshot.progress_sequence ?? 0,
  };
}

export function comparePlaybackCursor(
  candidate: PlaybackCursor,
  current: PlaybackCursor,
): -1 | 0 | 1 {
  if (candidate.generation < current.generation) return -1;
  if (candidate.generation > current.generation) return 1;
  if (candidate.sequence < current.sequence) return -1;
  if (candidate.sequence > current.sequence) return 1;
  return 0;
}

function isNewer(
  candidate: PlaybackCursor,
  current: PlaybackCursor | null,
): boolean {
  return current === null || comparePlaybackCursor(candidate, current) > 0;
}

function isAtOrBefore(
  candidate: PlaybackCursor,
  current: PlaybackCursor,
): boolean {
  return comparePlaybackCursor(candidate, current) <= 0;
}

function isOlderPlaybackGeneration(
  candidate: PlaybackCursor,
  latestProgress: PlaybackCursor | null,
): boolean {
  // Fence stale track/seek generations without comparing sequence numbers across
  // streams. Same-generation controls can arrive after a newer progress tick.
  return (
    latestProgress !== null && candidate.generation < latestProgress.generation
  );
}

/** Keeps controls and high-rate progress ordered independently. */
export class PlaybackSyncOrder {
  private latestProgress: PlaybackCursor | null = null;
  private latestControlSeen: PlaybackCursor | null = null;
  private latestControlApplied: PlaybackCursor | null = null;
  private pendingControls: PlaybackState | null = null;

  acceptProgress(progress: PlaybackProgressPayload): boolean {
    const cursor = cursorOf(progress);
    if (!isNewer(cursor, this.latestProgress)) return false;
    this.latestProgress = cursor;
    return true;
  }

  queuePlaybackSnapshot(snapshot: PlaybackState): PlaybackSnapshotOrderResult {
    const cursor = snapshotCursor(snapshot);
    const progressAccepted = this.acceptProgress({
      position_secs: snapshot.position_secs,
      duration_secs: snapshot.duration_secs,
      generation: cursor.generation,
      sequence: cursor.sequence,
    });
    if (
      isOlderPlaybackGeneration(cursor, this.latestProgress) ||
      !isNewer(cursor, this.latestControlSeen)
    ) {
      return { progressAccepted, controlsAccepted: false };
    }
    this.latestControlSeen = cursor;
    this.pendingControls = snapshot;
    return { progressAccepted, controlsAccepted: true };
  }

  applyInitialSnapshot(snapshot: PlaybackState): PlaybackSnapshotOrderResult {
    const cursor = snapshotCursor(snapshot);
    const progressAccepted = this.acceptProgress({
      position_secs: snapshot.position_secs,
      duration_secs: snapshot.duration_secs,
      generation: cursor.generation,
      sequence: cursor.sequence,
    });
    if (
      isOlderPlaybackGeneration(cursor, this.latestProgress) ||
      !isNewer(cursor, this.latestControlSeen)
    ) {
      return { progressAccepted, controlsAccepted: false };
    }
    this.latestControlSeen = cursor;
    this.latestControlApplied = cursor;
    if (
      this.pendingControls &&
      isAtOrBefore(snapshotCursor(this.pendingControls), cursor)
    ) {
      this.pendingControls = null;
    }
    return { progressAccepted, controlsAccepted: true };
  }

  takePendingSnapshot(): PlaybackState | null {
    const snapshot = this.pendingControls;
    this.pendingControls = null;
    if (!snapshot) return null;
    const cursor = snapshotCursor(snapshot);
    if (
      isOlderPlaybackGeneration(cursor, this.latestProgress) ||
      !isNewer(cursor, this.latestControlApplied)
    ) {
      return null;
    }
    this.latestControlApplied = cursor;
    return snapshot;
  }
}
