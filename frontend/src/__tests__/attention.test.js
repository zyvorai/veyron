import { describe, expect, it } from 'vitest';
import { ageMinutes, attentionItems, needsLook, warnCount } from '../attention.js';
import { mapPvc } from '../api.js';

const vm = (status, age) => ({ id: `default/web-${status}`, name: 'web', ns: 'default', status, age });

describe('attention', () => {
  it('reads the ages the API sends', () => {
    expect(ageMinutes('just now')).toBe(0);
    expect(ageMinutes('0m')).toBe(0);
    expect(ageMinutes('1h2m')).toBe(62);
    expect(ageMinutes('2d3h')).toBe(3060);
    expect(ageMinutes('2026-01-01T00:00:00Z', Date.parse('2026-01-01T00:03:00Z'))).toBe(3);
    expect(ageMinutes('—')).toBeNull();
    expect(ageMinutes('Unknown')).toBeNull();
  });

  it('does not count a machine that is merely booting, and does once it is stuck', () => {
    expect(needsLook(vm('Pending', '0m'))).toBe(false);
    expect(needsLook(vm('Provisioning', '4m'))).toBe(false);
    expect(needsLook(vm('Pending', '12m'))).toBe(true);
    expect(needsLook(vm('Pending', '—'))).toBe(true);
    expect(needsLook(vm('Failed', '0m'))).toBe(true);
    expect(warnCount([vm('Running', '1h0m'), vm('Pending', '1m'), vm('Degraded', '1m')])).toBe(1);
  });

  it('names each thing and where to open it', () => {
    const data = { vms: { rows: [vm('Failed', '1h0m')] }, pods: { rows: [] }, pvcs: { rows: [mapPvc({ name: 'data', namespace: 'db', status: 'Pending', age: '3h' }, 0)] } };
    expect(attentionItems(data)).toEqual([
      { page: 'vms', id: 'default/web-Failed', title: 'Machine web is Failed', detail: 'default' },
      { page: 'pvcs', id: 'db/data', title: 'Volume claim data is Pending', detail: 'db' },
    ]);
  });

  it('gives a claim that was just created the same grace', () => {
    expect(needsLook(mapPvc({ name: 'data', status: 'Pending', age: 'just now' }, 0))).toBe(false);
  });
});
