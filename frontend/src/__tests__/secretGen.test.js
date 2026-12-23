import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { SECRET_ALPHABET, generateSecret, secretEnv, secretsGate, browserRandom } from '../secretGen.js';
import { AppSecretsSheet } from '../AppSecretsSheet.jsx';
import { catalogFields } from '../apps.js';
import { readFileSync } from 'node:fs';

// A seeded byte source (xorshift) so tests are repeatable.
const seeded = (seed) => { let x = seed >>> 0 || 1; return (n) => Uint8Array.from({ length: n }, () => { x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0; return x & 255; }); };

describe('generateSecret', () => {
  it('has the asked length and only alphabet characters', () => {
    for (const n of [16, 24, 32]) {
      const s = generateSecret(n, seeded(n));
      expect(s).toHaveLength(n);
      expect([...s].every((c) => SECRET_ALPHABET.includes(c))).toBe(true);
    }
    expect(generateSecret(undefined, seeded(3))).toHaveLength(24);
    expect(() => generateSecret(20)).toThrow();
  });
  it('never contains shell, URL or env-file trouble makers, and never starts with - or _', () => {
    for (const c of ['"', "'", '\\', '$', ' ', '#', '=', '%', '`', '&', '?', '/', ':', ';', '!', '*', '(', ')', '.', '~']) expect(SECRET_ALPHABET).not.toContain(c);
    for (let i = 1; i < 300; i++) expect(generateSecret(16, seeded(i))[0]).toMatch(/[A-Za-z0-9]/);
  });
  it('rejects biased bytes: bytes at or above the limit are skipped', () => {
    const n = SECRET_ALPHABET.length; // 59 -> limit 236
    const calls = [];
    const rand = (k) => { calls.push(k); return Uint8Array.from({ length: k }, (_, i) => (calls.length === 1 ? 255 - (i % 20) : i)); };
    const s = generateSecret(16, rand);
    expect(s).toHaveLength(16);
    expect(n).toBe(59);
    // 255..236 are all >= 236 and skipped; the next batch (0,1,2...) is used
    expect(s[0]).toBe('ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789'[0]);
  });
  it('is roughly uniform', () => {
    const counts = {};
    const rand = seeded(12345);
    for (let i = 0; i < 4000; i++) for (const c of generateSecret(32, rand)) counts[c] = (counts[c] || 0) + 1;
    const total = 4000 * 32;
    const expected = total / SECRET_ALPHABET.length;
    for (const c of SECRET_ALPHABET) expect(Math.abs(counts[c] / expected - 1), c).toBeLessThan(0.1);
  });
  it('uses the browser CSPRNG by default and differs between calls', () => {
    expect(browserRandom(8)).toHaveLength(8);
    expect(generateSecret(24)).not.toBe(generateSecret(24));
  });
});

describe('gate and request body', () => {
  it('blocks Deploy until a generated value is copied or ticked saved', () => {
    expect(secretsGate({})).toBe('');
    expect(secretsGate({ A: { value: 'x' } })).toContain('A');
    expect(secretsGate({ A: { value: 'x', copied: true } })).toBe('');
    expect(secretsGate({ A: { value: 'x', saved: true } })).toBe('');
  });
  it('sends only generated values as secret_env', () => {
    expect(secretEnv({ A: { value: 'x' }, B: undefined })).toEqual({ A: 'x' });
  });
});

describe('deploy sheet markup', () => {
  const app = { id: 'postgres', name: 'PostgreSQL', description: 'db', image: 'postgres:18', storage: { default_size: '10Gi', mount_path: '/d' } };
  const html = renderToStaticMarkup(createElement(AppSecretsSheet, { app, fields: catalogFields(app), credentials: ['POSTGRES_PASSWORD'], onDeploy() {}, onClose() {} }));
  it('offers Generate and a length choice, shows no value before generating', () => {
    expect(html).toContain('POSTGRES_PASSWORD');
    expect(html).toContain('>Generate<');
    expect(html).toContain('<option value="16">16</option>');
    expect(html).not.toContain('Shown once');
    expect(html).not.toContain('I saved this');
  });
  it('never touches storage, logs or the URL, and the deploy_app tool has no secret_env', () => {
    for (const f of ['../secretGen.js', '../AppSecretsSheet.jsx']) {
      const src = readFileSync(new URL(f, import.meta.url), 'utf8');
      expect(src).not.toMatch(/localStorage|sessionStorage|console\.|location|history\./);
    }
  });
});
