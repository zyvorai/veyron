import { afterEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api.js';
import { emptyFindingsTitle, scanNotice, scoreLabel } from '../securityScan.js';

afterEach(() => vi.unstubAllGlobals());

const scan = (status, extra = {}) => ({ status, machines_total: 2, machines_scanned: 0, ...extra });

describe('vulnerability scan state', () => {
  it('is returned with the findings', async () => {
    const body = { findings: [], vulnerability_scan: scan('unavailable', { reason: 'boom' }) };
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify(body), { headers: { 'content-type': 'application/json' } })));
    vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {}, removeItem: () => {} });
    expect(await api.securityFindings()).toEqual({ findings: [], scan: body.vulnerability_scan });
  });

  it('is said when CVEs were not scanned, with the reason', () => {
    expect(scanNotice(scan('not_configured', { reason: 'VEYRON_TRIVY_URL is not set' }))).toContain('VEYRON_TRIVY_URL is not set');
    expect(scanNotice(scan('unavailable', { reason: 'HTTP 503' }))).toMatch(/unavailable.*no posture score.*HTTP 503/);
    expect(scanNotice(scan('partial', { machines_scanned: 1 }))).toContain('1 of 2');
    expect(scanNotice(undefined)).not.toBeNull();
    expect(scanNotice(scan('completed'))).toBeNull();
  });

  it('never lets an empty table or a score read as a clean scan', () => {
    for (const s of [scan('not_configured'), scan('unavailable'), scan('partial'), undefined]) {
      expect(emptyFindingsTitle(s)).toContain('not fully scanned');
    }
    expect(emptyFindingsTitle(scan('completed'))).not.toContain('not');
    expect(emptyFindingsTitle(scan('not_configured', { machines_total: 0 }))).toBe('No machines to assess.');
    expect(scoreLabel('configuration')).toBe('configuration score');
  });
});
