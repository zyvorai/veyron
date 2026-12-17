import { describe, expect, it } from 'vitest';
import { canMigrate, confirmPhrase, isStale, mapSource, parseExports, planBody, sourceBody } from './discovery.js';

describe('discovery helpers', () => {
  it('builds a source body and never invents credentials', () => {
    const b = sourceBody({ name: 'dc1', kind: 'vcenter', url: 'https://vc', username: 'u', password: 'p', tls: 'verify', allow_private: 'no' });
    expect(b).toEqual({ name: 'dc1', kind: 'vcenter', url: 'https://vc', username: 'u', password: 'p' });
  });
  it('marks insecure and private explicitly', () => {
    const b = sourceBody({ name: 'a', url: 'https://x', tls: 'insecure', allow_private: 'yes' });
    expect(b.insecure_skip_tls_verify).toBe(true);
    expect(b.allow_private).toBe(true);
  });
  it('shows INSECURE sources loudly and hides credentials', () => {
    const r = mapSource({ name: 'a', kind: 'proxmox', url: 'https://p', insecure: true, has_credentials: true, warnings: ['x'] });
    expect(r.tls).toBe('INSECURE');
    expect(r.status).toBe('INSECURE');
    expect(r.creds).toBe('Set (hidden)');
    expect(JSON.stringify(r)).not.toMatch(/secret|password/i);
  });
  it('builds plan options', () => {
    expect(planBody({ source: 's', target_namespace: 'ns', concurrency: '2', select: 'a, b', boot_only: 'yes' })).toEqual({
      source: 's',
      options: { namespace: 'ns', concurrency: 2, select: ['a', 'b'], allow_boot_disk_only: true },
    });
  });
  it('validates exports', () => {
    expect(parseExports('').value).toEqual({});
    expect(parseExports('nope').error).toBeTruthy();
    expect(parseExports('{"a":{"image_url":"u","sha256":"x"}}').error).toMatch(/sha256/);
    const ok = parseExports(JSON.stringify({ a: { image_url: 'u', sha256: 'a'.repeat(64) } }));
    expect(ok.value.a.image_url).toBe('u');
  });
  it('phrase, readiness and stale detection', () => {
    expect(confirmPhrase('dc1', 3)).toBe('migrate 3 vms from dc1');
    expect(canMigrate({ plan_hash: 'h', summary: { ready: 0 } })).toBe(false);
    expect(canMigrate({ plan_hash: 'h', summary: { ready: 1 } })).toBe(true);
    expect(isStale({ status: 409, message: 'the inventory changed since the plan' })).toBe(true);
    expect(isStale({ status: 400, message: 'inventory changed' })).toBe(false);
  });
});
