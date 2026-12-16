import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi } from '../api.js';
import { confirmDestroy } from '../destructive.js';
import {
  FRAMEWORKS, FW_NOTE, evidenceLines, scoreText, sortControls, statusInfo, summaryLines, waiverBody, waiverFields,
} from '../complianceFw.js';
import { CHAPTER_PAGES, FULL_BLEED_PAGES, NAV } from '../resources.js';

describe('compliance framework wording', () => {
  it('never words a manual, unreadable or needs-review control as a pass', () => {
    expect(statusInfo({ status: 'manual', automated: false })).toEqual({ label: 'Manual', tone: 'info' });
    expect(statusInfo({ status: 'manual', automated: true, dataUnavailable: true }).label).toBe('Could not read');
    expect(statusInfo({ status: 'manual', automated: true }).label).toBe('Needs review');
    expect(statusInfo({ status: 'pass', automated: true }).label).toBe('Pass');
    expect(statusInfo({ status: 'not_applicable', automated: true }).label).toBe('Not applicable');
  });

  it('a waived failure stays visibly a waiver, not a pass', () => {
    expect(statusInfo({ status: 'fail', automated: true, waiver: { id: 'w' } })).toEqual({ label: 'Waived', tone: 'warn' });
    expect(statusInfo({ status: 'fail', automated: true })).toEqual({ label: 'Fail', tone: 'err' });
  });

  it('says n/a instead of 0 or 100 when nothing could be scored', () => {
    expect(scoreText({ score: null })).toMatch(/n\/a/);
    expect(scoreText({ score: 0 })).toBe('0%');
    expect(scoreText({ score: 75 })).toBe('75%');
  });

  it('shows the manual count apart from the score', () => {
    const lines = summaryLines({ passed: 3, failed: 1, waived: 1, notApplicable: 2, unreadable: 0, needsReview: 1, manual: 12 });
    expect(lines[0]).toBe('Scored over 4 automated controls: 3 passed, 1 failed.');
    expect(lines[1]).toContain('12 manual controls need a person and are never passed');
  });

  it('puts what needs attention first', () => {
    const rows = sortControls([
      { id: 'a', status: 'pass', automated: true },
      { id: 'b', status: 'manual', automated: false },
      { id: 'c', status: 'fail', automated: true },
      { id: 'd', status: 'manual', automated: true, dataUnavailable: true },
    ]);
    expect(rows.map((r) => r.id)).toEqual(['c', 'd', 'b', 'a']);
  });

  it('the page note says it is not an audit or certification', () => {
    expect(FW_NOTE).toMatch(/not an audit, an assessment or a certification/);
    expect(FRAMEWORKS.map((f) => f[0])).toEqual(['pci-dss', 'hipaa', 'soc2']);
  });

  it('tags evidence with the check that read it', () => {
    expect(evidenceLines({ checks: [{ check: 'tls-ingress', evidence: ['Read 2 Ingresses'] }] })).toEqual(['tls-ingress: Read 2 Ingresses']);
    expect(evidenceLines({ checks: [] })).toEqual([]);
  });
});

describe('waiver form', () => {
  it('validates reason, approver and date, and builds the API body', () => {
    const [reason, approver, expires] = waiverFields('CC6.6');
    expect(reason.validate('short')).toBeTruthy();
    expect(reason.validate('Perimeter firewall filters it')).toBeNull();
    expect(approver.validate(' ')).toBeTruthy();
    expect(expires.validate('March')).toBeTruthy();
    expect(expires.validate('2027-03-01')).toBeNull();
    expect(waiverBody({ reason: ' why not ok ', approver: ' ciso ', expiresAt: '2027-03-01' }, 'soc2', 'CC6.6')).toEqual({
      framework: 'soc2', control: 'CC6.6', reason: 'why not ok', approver: 'ciso', expiresAt: '2027-03-01',
    });
  });
});

describe('compliance framework API calls', () => {
  const calls = [];
  const spy = () => vi.spyOn(globalThis, 'fetch').mockImplementation((url, opts) => {
    calls.push([String(url), opts?.method || 'GET', opts?.body]);
    return Promise.resolve(new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } }));
  });

  it('uses the compliance routes', async () => {
    const f = spy();
    calls.length = 0;
    await api.complianceFrameworks();
    await api.complianceFramework('pci-dss');
    await api.runCompliance('hipaa');
    await api.complianceRuns('soc2');
    await api.complianceRun('cr-soc2-1');
    await api.complianceRunCsv('cr-soc2-1');
    await api.complianceWaivers();
    await api.createComplianceWaiver({ framework: 'soc2' });
    expect(calls.map((c) => `${c[1]} ${c[0].replace(/^.*\/api\/v1/, '')}`)).toEqual([
      'GET /compliance/frameworks', 'GET /compliance/frameworks/pci-dss', 'POST /compliance/runs',
      'GET /compliance/runs?framework=soc2', 'GET /compliance/runs/cr-soc2-1', 'GET /compliance/runs/cr-soc2-1?format=csv',
      'GET /compliance/waivers', 'POST /compliance/waivers',
    ]);
    expect(JSON.parse(calls[2][2])).toEqual({ framework: 'hipaa' });
    f.mockRestore();
  });

  it('a waiver is revoked only through confirmDestroy', async () => {
    const f = spy();
    calls.length = 0;
    expect(Object.keys(api)).not.toContain('revokeComplianceWaiver');
    const ask = vi.fn().mockResolvedValue(false);
    expect(await confirmDestroy({ title: 't', message: 'm' }, (d) => d.revokeComplianceWaiver('wv-1'), { ask })).toBe(false);
    expect(calls).toEqual([]);
    await destructiveApi.revokeComplianceWaiver('wv-1');
    expect(calls[0][1]).toBe('DELETE');
    expect(calls[0][0]).toMatch(/\/compliance\/waivers\/wv-1$/);
    f.mockRestore();
  });
});

describe('compliance frameworks in the console', () => {
  it('is on the Security page, once in each page set', () => {
    expect(NAV.find((g) => g.g === 'Security').items.some((i) => i[0] === 'compliancefw')).toBe(true);
    expect(CHAPTER_PAGES.has('compliancefw')).toBe(true);
    expect(FULL_BLEED_PAGES.has('compliancefw')).toBe(true);
  });
});
