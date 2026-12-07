import { describe, expect, it } from 'vitest';
import { parseBytes, previewResize, resizeBody } from '../resize.js';

describe('quantities', () => {
  it('parses', () => {
    expect(parseBytes('4Gi')).toBe(4 * 1024 ** 3);
    expect(Number.isNaN(parseBytes('lots'))).toBe(true);
  });
});

describe('resize preview', () => {
  const cur = { cpus: 2, memory: '4Gi', maxCpu: 8, maxMemory: '16Gi' };
  it('grows live inside the ceiling', () => {
    expect(previewResize(cur, true, { cpus: 4, memory: '8Gi' })).toMatchObject({ ok: true, mode: 'hot', restart: false });
  });
  it('needs a restart beyond the ceiling or to shrink', () => {
    expect(previewResize(cur, true, { cpus: 16 })).toMatchObject({ mode: 'cold', restart: true });
    expect(previewResize(cur, true, { memory: '2Gi' })).toMatchObject({ mode: 'cold', restart: true });
  });
  it('needs a restart when there is no ceiling', () => {
    const r = previewResize({ cpus: 2, memory: '4Gi' }, true, { cpus: 3 });
    expect(r.restart).toBe(true);
    expect(r.hint).toMatch(/no vCPU/);
  });
  it('stopped machines resize with no restart', () => {
    expect(previewResize(cur, false, { cpus: 1 })).toMatchObject({ ok: true, mode: 'cold', restart: false });
  });
  it('rejects no-ops and bad input', () => {
    expect(previewResize(cur, true, { cpus: 2, memory: '4Gi' }).ok).toBe(false);
    expect(previewResize(cur, true, { memory: 'x' }).ok).toBe(false);
    expect(previewResize(cur, true, { cpus: 999 }).ok).toBe(false);
  });
  it('sends only changed fields', () => {
    expect(resizeBody(cur, { cpus: 4, memory: '4Gi' }, 'auto')).toEqual({ mode: 'auto', cpus: 4 });
    expect(resizeBody(cur, { cpus: 2, memory: ' 8Gi ' }, 'cold')).toEqual({ mode: 'cold', memory: '8Gi' });
  });
});
