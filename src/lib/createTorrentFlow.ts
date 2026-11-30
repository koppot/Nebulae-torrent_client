// Create-torrent dialog rules that do not depend on React, so they can be tested.

/** What the backend returns when the job was cancelled (metainfo::CREATE_TORRENT_CANCELLED). */
export const CREATE_TORRENT_CANCELLED = 'cancelled';
export const MISSING_SOURCE_MESSAGE = 'Please specify a source file or directory';
export const MISSING_TRACKER_MESSAGE = 'Please enter torrent tracker URL';

export function parseTrackerList(text: string): string[] {
  return text
    .split('\n')
    .map((t) => t.trim())
    .filter((t) => t.length > 0);
}

export type CreateInputCheck = { ok: true; trackers: string[] } | { ok: false; message: string };

/**
 * Validation runs BEFORE a job is started. Starting the "Hashing & Creating"
 * state first and then returning on a validation error left the Create button
 * stuck as "running" with nothing running (ASI-39).
 */
export function validateCreateInput(sourcePath: string, trackersText: string): CreateInputCheck {
  if (!sourcePath.trim()) return { ok: false, message: MISSING_SOURCE_MESSAGE };
  const trackers = parseTrackerList(trackersText);
  if (trackers.length === 0) return { ok: false, message: MISSING_TRACKER_MESSAGE };
  return { ok: true, trackers };
}

export function isCreateCancelled(err: unknown): boolean {
  return String(err).replace(/^Error:\s*/, '').trim() === CREATE_TORRENT_CANCELLED;
}
