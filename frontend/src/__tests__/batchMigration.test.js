import { describe, expect, it } from 'vitest';
import { canStart, isStale, itemLine, mapBatch, planBody, planFields, planSummary } from '../batchMigration.js';

describe('batch migration forms', () => {
  it('builds the request body and drops blank fields', () => {
    expect(planBody({ machines: 'ns/a, ns/b', labels: '', source_node: '', target_node: 'n2', strategy: 'live', concurrency: '3' })).toEqual({
      machines: ['ns/a', 'ns/b'],
      target_node: 'n2',
      strategy: 'live',
      concurrency: 3,
    });
    expect(planBody({ labels: 'tier=web,env=prod', source_node: ' n1 ' })).toEqual({
      labels: { tier: 'web', env: 'prod' },
      source_node: 'n1',
      strategy: 'live',
      concurrency: 2,
    });
  });

  it('validates machine names and labels', () => {
    const f = (n) => planFields().find((x) => x.name === n).validate;
    expect(f('machines')('ns/a,ns/b')).toBeNull();
    expect(f('machines')('a')).toBeTruthy();
    expect(f('labels')('tier=web')).toBeNull();
    expect(f('labels')('tier')).toBeTruthy();
  });

  it('says what a plan will do and refuses to start an empty one', () => {
    const plan = { plan_hash: 'abc', strategy: 'live', concurrency: 2, summary: { total: 3, ok: 2, blocked: 1 } };
    expect(planSummary(plan)).toBe('3 Machines: 2 can migrate, 1 blocked. Strategy live, 2 at a time.');
    expect(canStart(plan)).toBe(true);
    expect(canStart({ ...plan, summary: { total: 1, ok: 0, blocked: 1 } })).toBe(false);
    expect(canStart(null)).toBe(false);
  });

  it('recognises a changed fleet', () => {
    expect(isStale({ status: 409, message: 'the fleet changed since the plan was made' })).toBe(true);
    expect(isStale({ status: 409, message: 'batch x is still running' })).toBe(false);
    expect(isStale({ status: 500, message: 'fleet changed' })).toBe(false);
  });

  it('maps a batch and its per-Machine lines, with the rollback', () => {
    const b = mapBatch({
      id: 'mb-1',
      status: 'completed_with_failures',
      created_by: 'admin',
      items: [
        { namespace: 'ns', name: 'a', source_node: 'n1', target_node: 'n2', state: 'succeeded' },
        { namespace: 'ns', name: 'b', source_node: 'n1', target_node: 'n2', state: 'failed', message: 'refused' },
        { namespace: 'ns', name: 'c', source_node: 'n1', state: 'skipped', message: 'not running' },
      ],
    });
    expect(b.status).toBe('Completed with failures');
    expect(b.done).toBe('1 of 2');
    expect(b.failed).toBe('1');
    expect(b.running).toBe(false);
    expect(b.verified).toBe('mock-only');
    expect(itemLine(b.items[1])).toBe('ns/b n1 to n2: failed (refused)');
  });
});
