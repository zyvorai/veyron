import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { appendSample, pctTitle, overviewProblems } from '../overview.js';
import { ProblemList } from '../ProblemList.jsx';
import { Mission } from '../pages.jsx';

const data = {
  vms: { rows: [{ id: 'default/db', name: 'db', status: 'Failed', age: '3d0h' }, { id: 'default/new', name: 'new', status: 'Provisioning', age: '1m' }] },
  hosts: { rows: [{ id: 'node-b', name: 'node-b', status: 'Cordoned', cpu: 95, mem: 20 }] },
  pvcs: { rows: [] },
  snapshots: { rows: [{ id: 'default/s1', name: 's1', status: 'Failed', age: '2h0m', reason: 'no VolumeSnapshotClass' }] },
  alerts: { rows: [{ id: 'a1', name: 'DiskPressure', status: 'firing', message: 'disk 91% full' }] },
};
const render = (c, props) => renderToStaticMarkup(createElement(c, props));

describe('overview problems', () => {
  const list = overviewProblems(data, { failed: 3 });

  it('names each problem with where Open goes, skipping machines still starting', () => {
    expect(list.map((p) => [p.page, p.id, p.name])).toEqual([
      ['vms', 'default/db', 'db'],
      ['hosts', 'node-b', 'node-b'],
      ['snapshots', 'default/s1', 's1'],
      ['alerts', 'a1', 'DiskPressure'],
      ['hosts', 'node-b', 'node-b'],
      ['pods', undefined, '3 failed pods'],
    ]);
    expect(new Set(list.map((p) => p.key)).size).toBe(list.length);
    expect(list[2].why).toBe('no VolumeSnapshotClass');
  });

  it('offers a fix only where there is one, and only to a role that may do it', () => {
    expect(list.filter((p) => p.fix).map((p) => p.fix.action)).toEqual(['uncordon', 'failed-pods']);
    const admin = render(ProblemList, { problems: list, role: 'admin' });
    expect(admin).toContain('>Uncordon</button>');
    expect(admin).toContain('>Show failed pods</button>');
    expect(admin).toContain('aria-label="Open Machine db"');
    expect(render(ProblemList, { problems: list, role: 'readonly' })).not.toContain('>Uncordon<');
  });

  it('does not drop problems past the first screenful', () => {
    const many = { vms: { rows: Array.from({ length: 12 }, (_, i) => ({ id: `d/${i}`, name: `m${i}`, status: 'Failed' })) } };
    expect(overviewProblems(many)).toHaveLength(12);
    expect(render(ProblemList, { problems: overviewProblems(many) })).toContain('Show all 12');
  });

  it('puts the problems before the diagram and counts what it lists', () => {
    const html = render(Mission, { data, podSummary: { failed: 3 }, healthOk: true, role: 'admin', go() {}, onFix() {} });
    expect(html).toContain('A node is under pressure.');
    expect(html.indexOf('aria-label="Needs attention"')).toBeGreaterThan(-1);
    expect(html.indexOf('aria-label="Needs attention"')).toBeLessThan(html.indexOf('Live fleet diagram'));
    const calm = render(Mission, { data: { ...data, hosts: { rows: [] } }, healthOk: true, go() {} });
    expect(calm).toContain('3 things need a look.');
  });

  it('claims nothing is wrong only when it knows', () => {
    expect(render(ProblemList, { problems: [] })).toContain('No degraded');
    expect(render(Mission, { data: {}, healthOk: true, loaded: false, go() {} })).not.toContain('No degraded');
    expect(render(Mission, { data: {}, healthOk: false, go() {} })).not.toContain('No degraded');
  });
});

describe('unknown is not zero', () => {
  it('leaves an unknown sample out of a sparkline', () => {
    expect(appendSample([4], null)).toEqual([4]);
    expect(appendSample([4], undefined)).toEqual([4]);
    expect(appendSample(undefined, '—')).toEqual([]);
    expect(appendSample([4], 0)).toEqual([4, 0]);
    expect(appendSample([1, 2, 3], 4, 3)).toEqual([2, 3, 4]);
  });

  it('never titles a bar null% or undefined%', () => {
    expect(pctTitle('CPU', null)).toBe('CPU unknown');
    expect(pctTitle('Memory', undefined)).toBe('Memory unknown');
    expect(pctTitle('CPU', 0)).toBe('CPU 0%');
  });
});
