import { describe, expect, it } from 'vitest';
import { forkDisabledReason } from '../forkGate.js';
import { mapMigration } from '../api.js';

describe('forkDisabledReason', () => {
  it('is empty when the API has no opinion or allows it', () => {
    expect(forkDisabledReason({})).toBe('');
    expect(forkDisabledReason({ canFork: true })).toBe('');
    expect(forkDisabledReason(null)).toBe('');
  });
  it('explains a blocked machine', () => {
    expect(forkDisabledReason({ canFork: false, forkBlocker: 'Needs the FluxVM backend; this machine runs on QEMU' })).toMatch(/QEMU/);
    expect(forkDisabledReason({ canFork: false })).toMatch(/FluxVM/);
  });
});

describe('mapMigration on Kairon rows', () => {
  it('renders a Kairon migration row', () => {
    const r = mapMigration({ id: 'm1', vm_name: 'web', source_node: 'a', target_node: 'b', status: 'Running', migration_type: 'live', progress_percent: 25, started_at: '2026-12-07T00:00:00Z' }, 0);
    expect(r).toMatchObject({ vm: 'web', source: 'a', target: 'b', progress: '25%' });
  });
});
