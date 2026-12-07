import { describe, it, expect } from 'vitest';
import { statText, anyPending, applicableAverage, LOADING_TEXT } from '../loadingState.js';

describe('statText', () => {
  it('never shows a zero while loading', () => {
    expect(statText(0, true)).toBe(LOADING_TEXT);
  });
  it('shows a real zero once loaded', () => {
    expect(statText(0, false)).toBe('0');
  });
  it('falls back to a dash for missing values', () => {
    expect(statText(null, false)).toBe('—');
    expect(statText('', false)).toBe('—');
  });
});

describe('anyPending', () => {
  it('is pending until each key has settled (value or error)', () => {
    expect(anyPending({}, ['a'])).toBe(true);
    expect(anyPending({ a: { v: 1 } }, ['a', 'b'])).toBe(true);
    expect(anyPending({ a: { v: 1 }, b: { err: 'x' } }, ['a', 'b'])).toBe(false);
  });
});

describe('applicableAverage', () => {
  it('averages applicable frameworks only', () => {
    expect(applicableAverage([{ score: 50 }, { score: 100, applicable: true }, { score: 0, applicable: false }])).toBe(75);
  });
  it('is null (n/a) when nothing applies', () => {
    expect(applicableAverage([{ score: 0, applicable: false }])).toBeNull();
    expect(applicableAverage([])).toBeNull();
  });
});
