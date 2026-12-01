import { describe, expect, it } from 'vitest';
import {
  appendBoundedUiEntries,
  appendBoundedUiEntryDelta,
  MAX_UI_TRANSCRIPT_CHARACTERS,
  MAX_UI_TRANSCRIPT_ENTRIES,
  MAX_UI_TRANSCRIPT_ENTRY_CHARACTERS,
  type UiTranscriptEntry,
} from '../../src/ui/transcript-buffer.js';

function entries(count: number, size = 1): UiTranscriptEntry[] {
  return Array.from({ length: count }, (_, index) => ({
    id: index + 1,
    content: String(index + 1).repeat(size),
  }));
}

describe('bounded UI transcript buffer', () => {
  it('keeps the newest entries when the entry-count limit is exceeded', () => {
    const bounded = appendBoundedUiEntries([], entries(MAX_UI_TRANSCRIPT_ENTRIES + 3));
    expect(bounded).toHaveLength(MAX_UI_TRANSCRIPT_ENTRIES);
    expect(bounded[0]?.id).toBe(4);
    expect(bounded.at(-1)?.id).toBe(MAX_UI_TRANSCRIPT_ENTRIES + 3);
  });

  it('bounds total retained transcript characters', () => {
    const bounded = appendBoundedUiEntries([], entries(50, 100_000));
    expect(bounded.reduce((total, entry) => total + entry.content.length, 0))
      .toBeLessThanOrEqual(MAX_UI_TRANSCRIPT_CHARACTERS);
    expect(bounded.length).toBeLessThan(50);
  });

  it('clips one oversized entry instead of retaining the entire output in the TUI', () => {
    const bounded = appendBoundedUiEntries([], entries(1, MAX_UI_TRANSCRIPT_ENTRY_CHARACTERS + 10));
    expect(bounded[0]?.content.length).toBeLessThanOrEqual(MAX_UI_TRANSCRIPT_ENTRY_CHARACTERS);
    expect(bounded[0]?.content).toContain('earlier output omitted from the TUI');
  });

  it('bounds streamed appends and trims old entries when the total cap is reached', () => {
    const initial = appendBoundedUiEntries([], entries(40, 100_000));
    const id = initial.at(-1)!.id;
    const bounded = appendBoundedUiEntryDelta(initial, id, 'x'.repeat(100_000));
    expect(bounded.reduce((total, entry) => total + entry.content.length, 0))
      .toBeLessThanOrEqual(MAX_UI_TRANSCRIPT_CHARACTERS);
    expect(bounded.length).toBeLessThanOrEqual(MAX_UI_TRANSCRIPT_ENTRIES);
  });
});
