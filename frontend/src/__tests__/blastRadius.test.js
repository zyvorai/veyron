import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { affected, impactOf, pageImpact, sectionLines } from '../blastRadius.js';
import { ImpactReport } from '../BlastRadius.jsx';
import { deletePlan, powerPrompt } from '../destructive.js';
import { stepQuestion, workloadStep, podStep, containerStep } from '../workloadActions.js';

const client = () => ({ blastRadius: vi.fn().mockResolvedValue({ sections: [] }) });

describe('blast radius', () => {
  it('never reads a failed check as nothing affected', () => {
    expect(sectionLines({ items: [], could_not_check: [] })).toEqual([{ text: 'None found.', tone: 'none' }]);
    expect(sectionLines({ items: [], could_not_check: ['Services: not permitted'] })).toEqual([
      { text: 'Could not check: Services: not permitted', tone: 'unknown' },
    ]);
  });

  it('says so when the whole check fails', async () => {
    const broken = { blastRadius: vi.fn().mockRejectedValue(new Error('HTTP 403')) };
    const result = await impactOf([affected('pod', 'delete', { ns: 'a', name: 'p' })], broken)();
    const html = renderToStaticMarkup(createElement(ImpactReport, { result }));
    expect(html).toContain('Could not check what this affects: HTTP 403');
    expect(html).not.toContain('None found');
  });

  it('asks about a few targets and counts the rest', async () => {
    const c = client();
    const rows = Array.from({ length: 7 }, (_, i) => ({ ns: 'a', name: `p${i}` }));
    const result = await pageImpact('pods', 'delete', rows, c)();
    expect(c.blastRadius).toHaveBeenCalledTimes(5);
    expect(result.skipped).toBe(2);
  });

  it('asks about the same action the dialog is for', async () => {
    const c = client();
    const row = { ns: 'a', name: 'w', type: 'Deployment', replicas: 1 };
    await stepQuestion(workloadStep('scaledown', row), c).impact();
    await stepQuestion(podStep('restart', row), c).impact();
    await stepQuestion(containerStep('stop', row), c).impact();
    expect(c.blastRadius.mock.calls.map((x) => x.slice(0, 5))).toEqual([
      ['a', 'Deployment', 'w', 'scale', { replicas: 0 }],
      ['a', 'pod', 'w', 'restart', { replicas: undefined }],
      ['a', 'vm', 'w', 'stop', { replicas: undefined }],
    ]);
  });

  it('is offered by the delete and power questions for VMs, pods and volumes', () => {
    const rows = [{ ns: 'a', name: 'x' }];
    for (const page of ['vms', 'pods', 'pvcs', 'containers']) expect(deletePlan(page, rows).impact, page).toBeTypeOf('function');
    expect(deletePlan('networks', rows).impact).toBeUndefined();
    expect(powerPrompt('stop', rows).impact).toBeTypeOf('function');
    expect(powerPrompt('restart', rows).impact).toBeTypeOf('function');
  });
});
