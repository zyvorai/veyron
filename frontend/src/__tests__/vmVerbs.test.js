import { describe, expect, it } from 'vitest';
import { VERB_GROUP, resolvePendingVerb, verbItems, verbsFor } from '../vmVerbs.js';

const row = (o) => ({ id: 'default/web-01', name: 'web-01', ns: 'default', status: 'Running', ...o });

describe('verbsFor', () => {
  it('offers what a running machine can do', () => {
    expect(verbsFor(row())).toEqual(['stop', 'restart', 'pause', 'snapshot']);
  });
  it('offers start, not restart, for a stopped machine', () => {
    expect(verbsFor(row({ status: 'Stopped' }))).toEqual(['start', 'snapshot']);
  });
  it('offers unpause for a paused machine', () => {
    expect(verbsFor(row({ status: 'Paused' }))).toEqual(['stop', 'unpause', 'snapshot']);
  });
  it('offers nothing while the machine is busy or being deleted', () => {
    expect(verbsFor(row({ status: 'Provisioning' }))).toEqual([]);
    expect(verbsFor(row({ deleting: true }))).toEqual([]);
    expect(verbsFor(null)).toEqual([]);
  });
  it('offers only Stop while a restart is in flight, and no snapshot', () => {
    expect(verbsFor(row({ status: 'Restarting…', baseStatus: 'Running', powerOp: 'Restarting…' }))).toEqual(['stop']);
  });
});

describe('verbItems', () => {
  const run = () => {};
  it('labels each item "<Verb> <name>" in its own group, one per machine and verb', () => {
    const items = verbItems([row(), row({ id: 'default/db-01', name: 'db-01', status: 'Stopped' })], 'admin', run);
    expect(items.map((i) => i.label)).toEqual(['Stop web-01', 'Restart web-01', 'Pause web-01', 'Snapshot web-01', 'Start db-01', 'Snapshot db-01']);
    expect(new Set(items.map((i) => i.group))).toEqual(new Set([VERB_GROUP]));
    expect(new Set(items.map((i) => i.key)).size).toBe(items.length);
  });
  it('gives nothing to a read-only role and every verb to a write role', () => {
    expect(verbItems([row()], 'readonly', run)).toEqual([]);
    expect(verbItems([row()], 'write', run).length).toBe(4);
  });
  it('hands the verb and the row back when chosen', () => {
    const calls = [];
    const r = row();
    verbItems([r], 'admin', (v, rr) => calls.push([v, rr.id]))[1].run();
    expect(calls).toEqual([['restart', 'default/web-01']]);
  });
  it('shows the namespace in the hint only when it is not default', () => {
    expect(verbItems([row({ ns: 'team-a' })], 'admin', run)[0].hint).toContain('team-a');
    expect(verbItems([row()], 'admin', run)[0].hint).not.toContain('default');
  });
  it('skips rows without a name', () => {
    expect(verbItems([{ id: 'x', status: 'Running' }], 'admin', run)).toEqual([]);
  });
});

describe('resolvePendingVerb', () => {
  const pending = { verb: 'restart', id: 'default/web-01', name: 'web-01', at: 1000 };
  it('runs once the machine is in the list', () => {
    const r = row();
    expect(resolvePendingVerb(pending, [r], 2000)).toEqual({ step: 'run', row: r });
  });
  it('waits while the list does not have it yet', () => {
    expect(resolvePendingVerb(pending, [], 2000)).toEqual({ step: 'wait' });
    expect(resolvePendingVerb(pending, undefined, 2000)).toEqual({ step: 'wait' });
  });
  it('drops a verb that is too old, even if the machine has appeared since', () => {
    expect(resolvePendingVerb(pending, [row()], 1000 + 10_001)).toEqual({ step: 'drop' });
    expect(resolvePendingVerb(pending, [], 1000 + 10_001)).toEqual({ step: 'drop' });
  });
  it('does nothing without a pending verb', () => {
    expect(resolvePendingVerb(null, [row()], 5)).toEqual({ step: 'none' });
  });
});
