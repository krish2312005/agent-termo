export const MAX_UI_TRANSCRIPT_ENTRIES = 1_500;
export const MAX_UI_TRANSCRIPT_CHARACTERS = 4 * 1024 * 1024;
export const MAX_UI_TRANSCRIPT_ENTRY_CHARACTERS = 128 * 1024;

const TRUNCATION_MARKER = "\n… output truncated in the TUI; full tool/session history is retained …";

export interface UiTranscriptEntry {
  id: number;
  content: string;
}

export function boundUiEntryContent(content: string): string {
  if (content.length <= MAX_UI_TRANSCRIPT_ENTRY_CHARACTERS) return content;
  const keep = MAX_UI_TRANSCRIPT_ENTRY_CHARACTERS - TRUNCATION_MARKER.length;
  return content.slice(0, keep) + TRUNCATION_MARKER;
}

/** Append entries while keeping the visible transcript bounded by both count and characters. */
function trimBoundedUiEntries<T extends UiTranscriptEntry>(entries: readonly T[]): T[] {
  let start = Math.max(0, entries.length - MAX_UI_TRANSCRIPT_ENTRIES);
  let characters = 0;
  for (let index = start; index < entries.length; index++) characters += entries[index]!.content.length;
  while (start < entries.length - 1 && characters > MAX_UI_TRANSCRIPT_CHARACTERS) {
    characters -= entries[start]!.content.length;
    start++;
  }
  return entries.slice(start);
}

/** Append entries while keeping the visible transcript bounded by both count and characters. */
export function appendBoundedUiEntries<T extends UiTranscriptEntry>(
  current: readonly T[],
  additions: readonly T[],
): T[] {
  if (additions.length === 0) return current as T[];
  return trimBoundedUiEntries([
    ...current,
    ...additions.map((entry) => ({ ...entry, content: boundUiEntryContent(entry.content) })),
  ]);
}

/** Coalesce streamed text into one bounded entry without mapping the whole transcript. */
export function appendBoundedUiEntryDelta<T extends UiTranscriptEntry>(
  current: readonly T[],
  id: number,
  delta: string,
): T[] {
  if (!delta) return current as T[];
  let index = current.length - 1;
  while (index >= 0 && current[index]?.id !== id) index--;
  if (index < 0) return current as T[];
  const entry = current[index]!;
  const next = [...current];
  next[index] = { ...entry, content: boundUiEntryContent(entry.content + delta) };
  return trimBoundedUiEntries(next);
}
