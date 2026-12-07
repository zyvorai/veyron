import { describe, expect, it, vi } from 'vitest';
import { eligibleTargets, followMigration, migrationReport, noTargetMessage } from '../migration.js';

const node = (name, status = 'Ready', cordoned = false) => ({ name, status, cordoned });
const mig = (phase, message) => ({ metadata: { name: 'web-mig-1' }, status: { phase, message } });
const sleep = async () => {};

describe('migration targets', () => {
  it('finds none on a one-node cluster, so the request is refused', () => {
    expect(eligibleTargets([node('a')], 'a')).toEqual([]);
    expect(eligibleTargets([node('a')], '—')).toEqual([]);
    expect(noTargetMessage('web')).toMatch(/No migration was requested/);
  });
  it('skips cordoned and unready nodes', () => {
    expect(eligibleTargets([node('a'), node('b', 'Cordoned', true), node('c', 'NotReady')], 'a')).toEqual([]);
    expect(eligibleTargets([node('a'), node('b')], 'a').map((n) => n.name)).toEqual(['b']);
  });
});

describe('migration outcome', () => {
  it('reports Blocked with Kairon’s message, as an error', async () => {
    const list = vi.fn().mockResolvedValueOnce([mig('Pending')]).mockResolvedValue([mig('Blocked', 'no migration target available')]);
    const out = await followMigration({ vm: 'web', id: 'web-mig-1', list, sleep });
    expect(out).toMatchObject({ error: true, settled: true });
    expect(out.message).toBe('Migration of web is Blocked: no migration target available');
  });

  it('never says done for a request that was only created', async () => {
    for (const rows of [[], [mig('')], [mig('Pending')], [mig('Running')]]) {
      const out = await followMigration({ vm: 'web', id: 'web-mig-1', list: async () => rows, sleep, polls: 2 });
      expect(out.settled).toBe(false);
      expect(out.message).not.toMatch(/done|migrated to/i);
    }
  });

  it('reports success only when the migration succeeded', () => {
    expect(migrationReport('web', { status: { phase: 'Succeeded', targetNode: 'b' } }).message).toBe('web migrated to b');
    expect(migrationReport('web', mig('Failed', 'boom'))).toMatchObject({ error: true });
  });
});
