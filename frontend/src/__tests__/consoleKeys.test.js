import { describe, expect, it } from 'vitest';
import { MAX_TYPED, typedKeys } from '../consoleKeys.js';

describe('typedKeys', () => {
  it('maps printable ASCII to its own key code', () => {
    expect(typedKeys('aZ 9~').keys).toEqual([97, 90, 32, 57, 126]);
  });
  it('types a newline as Return and a tab as Tab; a carriage return is ignored', () => {
    expect(typedKeys('a\r\n\tb').keys).toEqual([97, 0xff0d, 0xff09, 98]);
  });
  it('counts characters it cannot type instead of sending the wrong key', () => {
    const t = typedKeys('é€a');
    expect(t.keys).toEqual([97]);
    expect(t.skipped).toBe(2);
  });
  it('stops at the limit and says how much was left out', () => {
    const t = typedKeys('x'.repeat(MAX_TYPED + 5));
    expect(t.keys).toHaveLength(MAX_TYPED);
    expect(t.cut).toBe(5);
  });
  it('handles nothing', () => {
    expect(typedKeys(undefined)).toEqual({ keys: [], skipped: 0, cut: 0 });
  });
});
