import { describe, expect, it } from 'vitest';
import { diffStats, fmtValue, foldDiff, lineDiff, verdictText } from '../yamlDiff.js';

const A = 'a: 1\nspec:\n  cpu: "2"\n  memory: 4Gi\nz: 9\n';

describe('lineDiff', () => {
  it('reports no change for identical documents', () => {
    const d = lineDiff(A, A);
    expect(diffStats(d)).toEqual({ added: 0, removed: 0, changed: false });
    expect(d).toHaveLength(5);
  });

  it('marks a changed line as one deletion and one addition in place', () => {
    const d = lineDiff(A, A.replace('"2"', '"4"'));
    expect(diffStats(d)).toEqual({ added: 1, removed: 1, changed: true });
    expect(d.map((x) => x.type)).toEqual(['same', 'same', 'del', 'add', 'same', 'same']);
    expect(d[2].text).toBe('  cpu: "2"');
    expect(d[3].text).toBe('  cpu: "4"');
  });

  it('handles inserted and removed lines and CRLF', () => {
    const d = lineDiff('a\nb\n', 'a\r\nx\r\nb\r\nc\r\n');
    expect(d.filter((x) => x.type === 'add').map((x) => x.text)).toEqual(['x', 'c']);
    expect(diffStats(d).removed).toBe(0);
    expect(lineDiff('', 'a\n')).toEqual([{ type: 'add', text: 'a' }]);
    expect(lineDiff('a\n', '')).toEqual([{ type: 'del', text: 'a' }]);
  });
});

describe('foldDiff', () => {
  it('collapses far-away unchanged lines into a gap', () => {
    const lines = Array.from({ length: 30 }, (_, i) => `l${i}`).join('\n');
    const d = lineDiff(lines, lines.replace('l15', 'changed'));
    const f = foldDiff(d, 2);
    expect(f.some((x) => x.type === 'gap')).toBe(true);
    expect(f.length).toBeLessThan(d.length);
    expect(f.filter((x) => x.type === 'add')).toHaveLength(1);
  });

  it('returns nothing to show when there are no changes', () => {
    expect(foldDiff(lineDiff(A, A))).toEqual([]);
  });
});

describe('verdictText / fmtValue', () => {
  it('summarises the server verdict', () => {
    expect(verdictText({ dry_run: true, changes: [{}, {}] })).toContain('2 fields would change');
    expect(verdictText({ applied: true, changes: [{}] })).toBe('Applied: 1 field changed');
    expect(verdictText({ changes: [] })).toBe('No changes');
    expect(verdictText(null)).toBe('');
  });
  it('formats values', () => {
    expect(fmtValue(undefined)).toBe('(unset)');
    expect(fmtValue('x')).toBe('x');
    expect(fmtValue({ a: 1 })).toBe('{"a":1}');
  });
});
