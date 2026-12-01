export const MAX_UI_TRANSCRIPT_ENTRIES = 1_500;
export const MAX_UI_TRANSCRIPT_CHARACTERS = 4 * 1024 * 1024;
export const MAX_UI_TRANSCRIPT_ENTRY_CHARACTERS = 128 * 1024;

const TRUNCATION_MARKER = "\n… earlier output omitted from the TUI …";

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
const characterCounts = new WeakMap<readonly UiTranscriptEntry[], number>();

function getCharacterCount(entries: readonly UiTranscriptEntry[]): number {
  const cached = characterCounts.get(entries);
  if (cached !== undefined) return cached;
  const count = entries.reduce((total, entry) => total + entry.content.length, 0);
  characterCounts.set(entries, count);
  return count;
}

function trimBoundedUiEntries<T extends UiTranscriptEntry>(entries: readonly T[], initialCharacters: number): T[] {
  let start = Math.max(0, entries.length - MAX_UI_TRANSCRIPT_ENTRIES);
  let characters = initialCharacters;
  for (let index = 0; index < start; index++) characters -= entries[index]!.content.length;
  while (start < entries.length - 1 && characters > MAX_UI_TRANSCRIPT_CHARACTERS) {
    characters -= entries[start]!.content.length;
    start++;
  }
  const result = entries.slice(start);
  characterCounts.set(result, characters);
  return result;
}

/** Append entries while keeping the visible transcript bounded by both count and characters. */
export function appendBoundedUiEntries<T extends UiTranscriptEntry>(
  current: readonly T[],
  additions: readonly T[],
): T[] {
  if (additions.length === 0) return current as T[];
  const boundedAdditions = additions.map((entry) => ({ ...entry, content: boundUiEntryContent(entry.content) }));
  const combined = [...current, ...boundedAdditions];
  const characters = getCharacterCount(current) + boundedAdditions.reduce((total, entry) => total + entry.content.length, 0);
  return trimBoundedUiEntries(combined, characters);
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
  const content = boundUiEntryContent(entry.content + delta);
  next[index] = { ...entry, content };
  const characters = getCharacterCount(current) + content.length - entry.content.length;
  return trimBoundedUiEntries(next, characters);
}
