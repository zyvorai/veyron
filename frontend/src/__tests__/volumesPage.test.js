import { describe, expect, it } from 'vitest';
import { fillPools, mapClass, mapPvc, mapVm, NOT_REPORTED, quantityBytes, rootDiskRows } from '../api.js';

describe('storage pools', () => {
  it('parses Kubernetes quantities', () => {
    expect(quantityBytes('20Gi')).toBe(20 * 1024 ** 3);
    expect(quantityBytes('500M')).toBe(500e6);
    expect(quantityBytes('')).toBeNull();
    expect(quantityBytes('abc')).toBeNull();
  });
  it('counts volumes and sums their size per class, and says usage is not reported', () => {
    const classes = [mapClass({ name: 'fast' }, 0), mapClass({ name: 'idle' }, 1)];
    const pvcs = [
      mapPvc({ name: 'a', namespace: 'x', storage_class: 'fast', capacity: '5Gi' }, 0),
      mapPvc({ name: 'b', namespace: 'x', storage_class: 'fast', capacity: '10Gi' }, 1),
    ];
    const [fast, idle] = fillPools(classes, pvcs);
    expect(fast.vols).toBe(2);
    expect(fast.total).toBe('15 GiB');
    expect(fast.used).toBe(NOT_REPORTED);
    expect(idle.vols).toBe(0);
    expect(idle.total).toBe('0');
  });
  it('lists the root disk of a machine that has no volume claim', () => {
    const vms = [
      mapVm({ name: 'fresh-1', namespace: 'd', status: 'Running', disk: '20Gi', veyron_managed: false }, 0),
      mapVm({ name: 'kv', namespace: 'd', disk: '20Gi' }, 1),
      mapVm({ name: 'nodisk', namespace: 'd', disk: 'N/A', veyron_managed: false }, 2),
    ];
    const rows = rootDiskRows(vms);
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ name: 'fresh-1 root disk', ns: 'd', size: '20 GiB' });
  });
});
