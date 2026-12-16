import { describe, expect, it } from 'vitest';
import { ageLabel, fleetHeadline, nodeLine, protectionCsv, protectionHeadline, ratingInfo, reasonLabel, verdictInfo } from '../fleetReports.js';

describe('failover wording', () => {
  it('names why a machine is blocked', () => {
    expect(verdictInfo({ verdict: 'restartable' })).toEqual({ label: 'Restarts', tone: 'ok' });
    expect(verdictInfo({ verdict: 'blocked', reason_code: 'local_storage' })).toEqual({ label: 'Local storage', tone: 'err' });
    expect(reasonLabel('other')).toBe('other');
  });

  it('is honest on a single node and clear on N+1', () => {
    const single = { fleet: { nodes: 1, n_plus_1: false, summary: 'Single node: no other node.' } };
    expect(fleetHeadline(single).tone).toBe('warn');
    expect(fleetHeadline({ fleet: { nodes: 3, n_plus_1: true, summary: 'N+1' } }).tone).toBe('ok');
    expect(fleetHeadline({ fleet: { nodes: 3, n_plus_1: false, summary: 'x' } }).tone).toBe('err');
    expect(fleetHeadline(null).text).toBe('');
  });

  it('summarises a node', () => {
    expect(nodeLine({ running_machines: 0 })).toBe('No running machines.');
    expect(nodeLine({ running_machines: 3, restartable: 2, required_cpu_cores: 4, required_memory_gib: 8, survivor_free_cpu_cores: 6, survivor_free_memory_gib: 9 }))
      .toContain('2 of 3 would restart');
  });
});

describe('protection report', () => {
  it('maps ratings and ages', () => {
    expect(ratingInfo('at_risk').tone).toBe('warn');
    expect(ratingInfo('nope').label).toBe('Unknown');
    expect(ageLabel(null)).toBe('—');
    expect(ageLabel(5)).toBe('5 h');
    expect(ageLabel(96)).toBe('4 d');
    expect(protectionHeadline({ summary: { total: 1, protected: 0, at_risk: 1, unprotected: 0, unknown: 0 } })).toBe('1 machine: 0 protected, 1 at risk, 0 unprotected, 0 unknown.');
  });

  it('exports CSV with quoting and formula protection', () => {
    const csv = protectionCsv({ machines: [{ namespace: 'd', name: '=x', phase: 'Running', rating: 'at_risk', backup: 'none', schedule: 'none', snapshot: 'none', self_healing: 'unknown', reasons: ['No backup, none', 'b'] }] });
    const [head, row] = csv.split('\n');
    expect(head.startsWith('namespace,machine,phase,rating')).toBe(true);
    expect(row).toContain("'=x");
    expect(row).toContain('"No backup, none | b"');
  });
});
