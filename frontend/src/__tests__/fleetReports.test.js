import { describe, expect, it } from 'vitest';
import { ageLabel, blockedRows, buildWhatIfBody, costLine, nPlusOneLine, whatIfHeadline, fleetHeadline, nodeLine, protectionCsv, protectionHeadline, ratingInfo, reasonLabel, verdictInfo } from '../fleetReports.js';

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

describe('what-if capacity planner', () => {
  const base = { source: 'none', template: '', cpu: '', memoryGib: '', diskGib: '', count: '', nodeAction: 'none', node: '' };

  it('builds a template request and defaults the count to 1', () => {
    expect(buildWhatIfBody({ ...base, source: 'template', template: ' ubuntu-24.04 ', count: '20' }).body).toEqual({ additions: [{ template: 'ubuntu-24.04', count: 20 }] });
    expect(buildWhatIfBody({ ...base, source: 'template', template: 'x' }).body.additions[0].count).toBe(1);
  });

  it('builds a custom request with an optional disk, and allows count 0', () => {
    expect(buildWhatIfBody({ ...base, source: 'custom', cpu: '4', memoryGib: '8.5', diskGib: '100', count: '3' }).body)
      .toEqual({ additions: [{ cpu: 4, memory_gib: 8.5, count: 3, disk_gib: 100 }] });
    expect(buildWhatIfBody({ ...base, source: 'custom', cpu: '2', memoryGib: '4', count: '0' }).body.additions[0]).toEqual({ cpu: 2, memory_gib: 4, count: 0 });
  });

  it('builds drain and cordon requests, alone or with additions', () => {
    expect(buildWhatIfBody({ ...base, nodeAction: 'drain', node: 'n1' }).body).toEqual({ drain: ['n1'] });
    expect(buildWhatIfBody({ ...base, nodeAction: 'cordon', node: 'n2', source: 'template', template: 't' }).body)
      .toEqual({ additions: [{ template: 't', count: 1 }], cordon: ['n2'] });
  });

  it('refuses a form that asks for nothing or is malformed', () => {
    expect(buildWhatIfBody(base).error).toMatch(/Add machines/);
    expect(buildWhatIfBody({ ...base, nodeAction: 'drain' }).error).toMatch(/node/);
    expect(buildWhatIfBody({ ...base, source: 'template' }).error).toMatch(/template/);
    expect(buildWhatIfBody({ ...base, source: 'template', template: 't', count: '501' }).error).toMatch(/Count/);
    expect(buildWhatIfBody({ ...base, source: 'template', template: 't', count: '1.5' }).error).toMatch(/Count/);
    expect(buildWhatIfBody({ ...base, source: 'custom', cpu: '0', memoryGib: '4' }).error).toMatch(/vCPU/);
    expect(buildWhatIfBody({ ...base, source: 'custom', cpu: '2', memoryGib: '' }).error).toMatch(/Memory/);
    expect(buildWhatIfBody({ ...base, source: 'custom', cpu: '2', memoryGib: '4', diskGib: '-1' }).error).toMatch(/Disk/);
  });

  it('words the answer, with the tone following fit and N+1', () => {
    expect(whatIfHeadline({ fits: true, summary: 's', n_plus_1_after: { holds: true } }).tone).toBe('ok');
    expect(whatIfHeadline({ fits: true, summary: 's', n_plus_1_after: { holds: false } }).tone).toBe('warn');
    expect(whatIfHeadline({ fits: false, summary: 's', n_plus_1_after: { holds: true } }).tone).toBe('err');
    expect(whatIfHeadline(null)).toEqual({ text: '', tone: 'info' });
  });

  it('lists blocked machines from both a drain and the additions', () => {
    const r = {
      drain: { machines: [{ verdict: 'blocked', namespace: 'ns', name: 'p', reason_code: 'pinned', reason: 'Pinned.' }, { verdict: 'restartable', namespace: 'ns', name: 'q' }] },
      additions: { machines: [{ verdict: 'blocked', namespace: 'new', name: 'web-5', reason_code: 'memory', reason: 'Needs 4 GiB.' }, { verdict: 'restartable', name: 'web-1' }] },
    };
    expect(blockedRows(r)).toEqual([
      { key: 'd/ns/p', what: 'ns/p (drain)', reason: 'Pinned to the node', detail: 'Pinned.' },
      { key: 'a/web-5', what: 'web-5 (new)', reason: 'Not enough memory', detail: 'Needs 4 GiB.' },
    ]);
    expect(blockedRows(null)).toEqual([]);
  });

  it('says no list price instead of a number', () => {
    expect(costLine({ status: 'no_list_price' })).toBe('Monthly cost: no list price.');
    expect(costLine({ status: 'priced', currency: 'USD', requested_monthly: 10, placed_monthly: 10 })).toBe('Monthly cost: 10.00 USD.');
    expect(costLine({ status: 'priced', currency: 'USD', requested_monthly: 10, placed_monthly: 4 })).toContain('4.00 USD for the machines that fit, 10.00 USD for all requested');
    expect(costLine(undefined)).toBe('');
  });

  it('words N+1 before and after', () => {
    const r = { n_plus_1_before: true, n_plus_1_after: { holds: false, at_risk_nodes: ['b', 'c'] } };
    expect(nPlusOneLine(r)).toBe('N+1 holds now and does not hold after the change. Losing b, c would strand machines.');
    expect(nPlusOneLine({ n_plus_1_before: false, n_plus_1_after: { holds: true } })).toBe('N+1 does not hold now and holds after the change.');
  });
});
