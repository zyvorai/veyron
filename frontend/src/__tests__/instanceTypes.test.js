import { describe, expect, it } from 'vitest';
import {
  formatQuantity,
  groupSeries,
  parseBytes,
  seriesOf,
  sizeFields,
  sizeNote,
} from '../instanceTypes.js';

const t = (name, cpus, memory, extra = {}) => ({ name, cpus, memory, ...extra });

describe('quantities', () => {
  it('parses and formats', () => {
    expect(parseBytes('4Gi')).toBe(4 * 1024 ** 3);
    expect(parseBytes('512Mi')).toBe(512 * 1024 ** 2);
    expect(parseBytes('2G')).toBe(2e9);
    expect(Number.isNaN(parseBytes('lots'))).toBe(true);
    expect(formatQuantity(8 * 1024 ** 3)).toBe('8Gi');
    expect(formatQuantity(512 * 1024 ** 2)).toBe('512Mi');
    expect(formatQuantity(0)).toBe('');
  });
  it('writes a size note', () => {
    expect(sizeNote(2, '8Gi')).toBe('2 vCPU · 8 GiB');
    expect(sizeNote(1, '512Mi')).toBe('1 vCPU · 512 MiB');
  });
});

describe('catalog grouping', () => {
  it('groups by series, built-in first, sizes ascending', () => {
    const g = groupSeries([
      t('mine', 2, '3Gi'),
      t('m1.large', 2, '16Gi'),
      t('u1.xlarge', 4, '16Gi'),
      t('u1.small', 1, '2Gi'),
      t('u1.medium', 1, '4Gi'),
    ]);
    expect(g.map((x) => x.id)).toEqual(['m1', 'u1', 'custom']);
    expect(g[1].items.map((x) => x.name)).toEqual(['u1.small', 'u1.medium', 'u1.xlarge']);
    expect(g[0].label).toBe('Memory optimized');
  });
  it('uses the server series label when present', () => {
    expect(seriesOf({ name: 'odd', series: 'u1' })).toBe('u1');
    expect(groupSeries(null)).toEqual([]);
  });
});

describe('create body', () => {
  it('an instance type replaces cpus/memory', () => {
    expect(sizeFields({ instanceType: 'u1.large', cpus: 4, memory: '8Gi' })).toEqual({ instance_type: 'u1.large' });
  });
  it('keeps the template-only path unchanged', () => {
    expect(sizeFields({ cpus: 4, memory: '8Gi' })).toEqual({ cpus: 4, memory: '8Gi' });
    expect(sizeFields({})).toEqual({});
  });
});
