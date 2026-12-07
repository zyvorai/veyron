import { describe, expect, it } from 'vitest';
import { bundleText, exportSummary, exportableNamespaces } from '../gitopsExport.js';

describe('gitops export helpers', () => {
  it('bundles files under path headers', () => {
    const t = bundleText([
      { path: 'kustomization.yaml', content: 'kind: Kustomization' },
      { path: 'machines/a.yaml', content: 'kind: Machine\n' },
    ]);
    expect(t).toBe('# ---- kustomization.yaml\nkind: Kustomization\n\n# ---- machines/a.yaml\nkind: Machine\n');
  });

  it('summarises count, skips and warnings', () => {
    expect(exportSummary({ namespace: 'prod', count: 1 })).toBe('1 Machine exported from prod');
    const s = exportSummary({
      namespace: 'prod',
      count: 2,
      skipped: [{ name: 'x', reason: 'owned by another resource' }],
      warnings: [{ name: 'a', warning: 'w' }],
    });
    expect(s).toContain('2 Machines');
    expect(s).toContain('x: owned by another resource');
    expect(s).toContain('1 warning');
    expect(exportSummary(null)).toBe('');
  });

  it('drops system namespaces and duplicates', () => {
    expect(exportableNamespaces(['default', 'kube-system', 'kairon-system', 'prod', 'prod', undefined])).toEqual(['default', 'prod']);
  });
});
