import { describe, expect, it } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { OPS_GROUPS, OPS_LABELS, opsGroup, opsHint, opsLabel } from '../opsGroups.js';
import { OpsGroup } from '../OpsGroup.jsx';
import { cellTitle } from '../Table.jsx';
import { mapVm } from '../api.js';

describe('Ops tab groups', () => {
  it('are in the agreed order with the danger zone last', () => {
    expect(OPS_GROUPS.map((g) => g.id)).toEqual(['power', 'resize', 'access', 'guest', 'advanced', 'danger']);
    expect(OPS_GROUPS.filter((g) => g.danger).map((g) => g.id)).toEqual(['danger']);
    expect(OPS_GROUPS.at(-1).danger).toBe(true);
  });
  it('keep the risky and rarely used groups closed by default', () => {
    expect(opsGroup('danger').open).toBe(false);
    expect(opsGroup('advanced').open).toBe(false);
    expect(opsGroup('resize').open).toBe(true);
  });
  it('render a collapsed danger group without the open attribute', () => {
    const html = renderToStaticMarkup(createElement(OpsGroup, { id: 'danger' }, 'x'));
    expect(html).toContain('ops-group danger');
    expect(html).not.toMatch(/<details[^>]* open/);
    expect(renderToStaticMarkup(createElement(OpsGroup, { id: 'power' }, 'x'))).toMatch(/<details[^>]* open/);
  });
  it('give every control a label and a hint, without raw jargon', () => {
    for (const [k, v] of Object.entries(OPS_LABELS)) {
      expect(v.label, k).toBeTruthy();
      expect(v.hint, k).toBeTruthy();
    }
    const labels = Object.values(OPS_LABELS).map((v) => v.label).join(' | ');
    expect(labels).not.toMatch(/fstrim|Fork plan|\(JSON\)|expose/i);
    expect(opsLabel('atlasSnap')).toMatch(/Atlas/);
    expect(opsHint('placement')).toMatch(/JSON/);
    expect(opsLabel('nope')).toBe('nope');
  });
});

describe('list cells', () => {
  it('gives truncated text a hover title but not meters or status', () => {
    expect(cellTitle(['kernel', 'Kernel', 'm'], { kernel: '5.14.0-570.el9.x86_64' })).toBe('5.14.0-570.el9.x86_64');
    expect(cellTitle(['disk', 'Disk', 'n', ' GiB'], { disk: 20 })).toBe('20 GiB');
    expect(cellTitle(['cpu', 'CPU', 'meter'], { cpu: 40 })).toBeUndefined();
    expect(cellTitle(['status', 'Status', 'st'], { status: 'Ready' })).toBeUndefined();
    expect(cellTitle(['kernel', 'Kernel', 'm'], { kernel: '—' })).toBeUndefined();
  });
  it('shows the disk size in the machine drawer', () => {
    expect(mapVm({ name: 'a', disk_gb: 20 }, 0).diskSize).toBe('20 GiB');
    expect(mapVm({ name: 'a' }, 0).diskSize).toBe('—');
  });
});
