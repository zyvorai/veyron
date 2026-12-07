import { describe, expect, it } from 'vitest';
import { groupFiringAlerts } from '../alertGroups.js';

const a = (id, name, source, status, fired_at, message = 'm') => ({ id, name, source, status, fired_at, message });

describe('groupFiringAlerts', () => {
  it('folds alerts with one cause into one row with a count', () => {
    const rows = [a(1, 'FailedScheduling', 'default-scheduler', 'firing', '2026-12-07T04:00', 'old'), a(2, 'FailedScheduling', 'default-scheduler', 'firing', '2026-12-07T04:05', 'new'), a(3, 'BackOff', 'kubelet', 'firing', '2026-12-07T04:01')];
    const out = groupFiringAlerts(rows);
    expect(out).toHaveLength(2);
    const fs = out.find((r) => r.name.startsWith('FailedScheduling'));
    expect(fs.name).toBe('FailedScheduling ×2');
    expect(fs.why).toBe('new');
  });
  it('leaves a lone alert unsuffixed and skips resolved ones', () => {
    const out = groupFiringAlerts([a(1, 'BackOff', 'kubelet', 'firing', 'x'), a(2, 'Old', 'kubelet', 'resolved', 'x')]);
    expect(out.map((r) => r.name)).toEqual(['BackOff']);
  });
  it('copes with nothing', () => {
    expect(groupFiringAlerts(undefined)).toEqual([]);
  });
});
