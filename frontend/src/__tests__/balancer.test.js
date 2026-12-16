import { describe, expect, it } from 'vitest';
import { autoLine, balancerHeadline, mapBalancerNode, settingsBody, settingsFields, skippedLine, suggestionLine } from '../balancer.js';

describe('balancer helpers', () => {
  it('maps a node to a table row', () => {
    const row = mapBalancerNode({
      name: 'n1', eligible: true, machines: 3, cpu_alloc: 8, cpu_used: 4, cpu_ratio: 50, mem_alloc_mib: 16384,
      mem_requested_mib: 8192, mem_ratio: 50, load: 50, cpu_basis: 'requested', note: null,
    });
    expect(row).toMatchObject({ id: 'n1', status: 'Ready', load: '50%', basis: 'requested', note: '' });
    expect(mapBalancerNode({ name: 'n2', eligible: false, note: 'cordoned', load: 0 }).status).toBe('Excluded');
    expect(mapBalancerNode({ name: 'n3', eligible: true, load: 90, cpu_basis: 'live' })).toMatchObject({ status: 'Hot', basis: 'live CPU' });
  });

  it('says plainly that one node has nothing to balance', () => {
    const h = balancerHeadline({ mode: 'suggest', score: 0, threshold: 15, message: 'One node: nothing to balance.' });
    expect(h).toContain('One node: nothing to balance.');
  });

  it('describes suggestions and skips', () => {
    expect(suggestionLine({ vm: 'a/b', from: 'n1', to: 'n2', score_before: 20, score_after: 8, reason: 'r' })).toBe('a/b: n1 to n2, score 20 to 8. r');
    expect(skippedLine({ vm: 'a/c', node: 'n1', reasons: ['pinned to a node', 'has a lease'] })).toBe('a/c on n1: pinned to a node; has a lease');
  });

  it('reports the auto worker state and why it stopped', () => {
    expect(autoLine({ mode: 'auto', auto: { halted: { reason: 'boom' } } })).toContain('stopped after a failure: boom');
    expect(autoLine({ mode: 'auto', auto: { pending: { vm: 'a/b' } } })).toContain('Waiting for a/b');
    expect(autoLine({ mode: 'auto', auto: { movesLastHour: 1, maxMovesPerHour: 2, cooldownRemainingSeconds: 600 } })).toBe(
      '1 of 2 moves used this hour, cooling down for 10 min.',
    );
    expect(autoLine({ mode: 'suggest', auto: { movesLastHour: 0, maxMovesPerHour: 2, cooldownRemainingSeconds: 0 } })).toBe('');
  });

  it('builds the settings request and validates numbers', () => {
    const fields = settingsFields({ mode: 'suggest', threshold: 12, excluded_namespaces: ['prod'], excluded_labels: [] });
    expect(fields.map((f) => f.name)).toEqual([
      'mode', 'threshold', 'cooldown_minutes', 'max_moves_per_hour', 'excluded_namespaces', 'excluded_labels',
    ]);
    expect(fields[1].validate('99')).toBeTruthy();
    expect(fields[1].validate('12')).toBeNull();
    expect(fields[4].defaultValue).toBe('prod');
    expect(
      settingsBody({ mode: 'auto', threshold: '10', cooldown_minutes: '5', max_moves_per_hour: '1', excluded_namespaces: 'a, b', excluded_labels: '' }),
    ).toEqual({ mode: 'auto', threshold: 10, cooldown_minutes: 5, max_moves_per_hour: 1, excluded_namespaces: ['a', 'b'], excluded_labels: [] });
  });
});
