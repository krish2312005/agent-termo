import { describe, expect, it } from 'vitest';
import {
  getOmniaSelectionAfterActivity,
  isOmniaScrollAtBottom,
} from '../../src/ui/omnia-dashboard.js';

describe('OMNIA dashboard scrolling', () => {
  it('detects the bottom of the scroll viewport with a small render tolerance', () => {
    expect(isOmniaScrollAtBottom(80, 20, 100)).toBe(true);
    expect(isOmniaScrollAtBottom(77, 20, 100)).toBe(false);
    expect(isOmniaScrollAtBottom(0, 20, 100)).toBe(false);
  });

  it('follows new activity only when the user was following the latest item', () => {
    expect(getOmniaSelectionAfterActivity(12, 18, true)).toBe(18);
    expect(getOmniaSelectionAfterActivity(12, 18, false)).toBe(12);
  });

  it('clamps a manually selected row when old activity is removed', () => {
    expect(getOmniaSelectionAfterActivity(20, 8, false)).toBe(8);
  });
});
