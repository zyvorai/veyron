import { describe, expect, it } from 'vitest';
import { mapMachineSet } from '../api.js';
import { RES_META, pageLabel } from '../resources.js';

describe('machine sets', () => {
  it('shows desired and ready replicas and whether the set has caught up', () => {
    const row = mapMachineSet({ name: 'web', namespace: 'prod', replicas: 3, ready: 2, updated: 3, strategy: 'RollingUpdate' }, 0);
    expect(row).toMatchObject({ id: 'prod/web', name: 'web', ns: 'prod', replicas: 3, ready: '2/3', status: 'Pending', strategy: 'RollingUpdate' });
    expect(mapMachineSet({ name: 'web', replicas: 2, ready: 2 }, 0).status).toBe('Ready');
  });
  it('treats a paused set as paused, and a set with no status yet as not ready', () => {
    expect(mapMachineSet({ name: 'a', replicas: 1, ready: 1, paused: true }, 0).status).toBe('Paused');
    expect(mapMachineSet({ name: 'a', replicas: 1 }, 0).status).toBe('Pending');
    expect(mapMachineSet({ name: 'a', replicas: 0 }, 0).status).toBe('Ready');
  });
  it('shows how long ago the set was created, not a raw timestamp', () => {
    const made = new Date(Date.now() - 3 * 3600 * 1000).toISOString();
    expect(mapMachineSet({ name: 'a', replicas: 1, created: made }, 0).age).toBe('3h ago');
    expect(mapMachineSet({ name: 'a', replicas: 1 }, 0).age).toBe('—');
  });
  it('is a page with only the scale actions', () => {
    expect(RES_META.machinesets.acts).toEqual(['scaleup', 'scaledown']);
    expect(RES_META.machinesets.kind).toBe('MachineSet');
  });
  it('keeps the empty-state headline short and puts the how-to in the hint', () => {
    expect(RES_META.machinesets.empty.length).toBeLessThan(40);
    expect(RES_META.machinesets.emptyHint).toMatch(/kubectl/);
  });
  it('capitalises every Compute nav label', () => {
    expect(pageLabel('maintenance')).toBe('Maintenance');
  });
});
