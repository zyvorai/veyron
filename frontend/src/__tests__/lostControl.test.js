import { describe, it, expect } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { controlBlock } from '../attention.js';
import { errorRemedy, guestRemedy, remedyFor } from '../remedies.js';
import { ActionBar } from '../Inspector.jsx';
import { VmRowsContext } from '../roles.js';

const demo = { ns: 'default', name: 'demo', status: 'Running', control: { reason: 'ControlSocketMissing', message: 'socket gone' } };
const fine = { ns: 'default', name: 'web', status: 'Running' };
const vms = [demo, fine];
// The capability answer of a server that does not know about lost control.
const caps = {
  machines: ['demo', 'web'].map((name) => ({ namespace: 'default', name, mechanism: 'checkpoint', csi_snapshots: { available: false }, checkpoints: { available: true } })),
};
const ids = (r) => r.actions.map((a) => a.id);
const failed = (vm, over) => ({ ns: 'default', name: 's1', vm, status: 'Failed', reason: 'machine has no PVC-backed spec.volumes to snapshot', ...over });
const NEEDS = /demo needs a power cycle first/;

describe('fixes for a machine FluxVM cannot control', () => {
  it('offers a power cycle instead of a checkpoint on a failed snapshot', () => {
    const r = remedyFor('Snapshot', failed('demo'), { vms, caps });
    expect(ids(r)).toEqual(['power-cycle', 'delete-record']);
    expect(r.explain).toMatch(NEEDS);
    expect(r.explain).not.toMatch(/works for demo now/);
    expect(ids(remedyFor('Snapshot', failed('web'), { vms, caps }))).toContain('take-snapshot');
  });

  it('does the same for backups, migrations, schedules and error help', () => {
    const cases = [
      remedyFor('Backup', failed('demo', { reason: 'boom' }), { vms }),
      remedyFor('Backup', failed('demo', { reason: 'machine boots from volumes' }), { vms }),
      remedyFor('Migration', failed('demo', { reason: 'boom' }), { vms }),
      remedyFor('Schedule', { ns: 'default', name: 'd', vm: 'demo', status: 'Enabled', lastStatus: 'boom' }, { vms }),
      remedyFor('Schedule', failed('demo', { status: 'Enabled', lastStatus: 'machine has no PVC-backed volume' }), { vms }),
      errorRemedy('cannot hotplug: max memory', { ns: 'default', name: 'demo', vms }),
    ];
    for (const r of cases) {
      expect(ids(r)[0]).toBe('power-cycle');
      expect(r.explain).toMatch(NEEDS);
      for (const id of ['take-snapshot', 'retry-backup', 'retry-migration', 'run-schedule']) expect(ids(r)).not.toContain(id);
      expect(r.actions.map((a) => a.label)).not.toContain('Resize with a restart');
    }
    expect(ids(guestRemedy({ ns: 'default', name: 'demo', running: true, lost: true }))).toEqual(['power-cycle']);
  });

  it('blocks the actions that go through the hypervisor, not the ways out', () => {
    for (const a of ['pause', 'migrate', 'snapshot', 'fork', 'capture', 'eject']) {
      expect(controlBlock('VirtualMachine', a, [demo], vms)).toMatch(NEEDS);
      expect(controlBlock('VirtualMachine', a, [fine], vms)).toBe('');
    }
    for (const a of ['start', 'stop', 'restart', 'delete', 'clone']) expect(controlBlock('VirtualMachine', a, [demo], vms)).toBe('');
    expect(controlBlock('Backup', 'run', [{ ns: 'default', vm: 'demo' }], vms)).toMatch(NEEDS);
    expect(controlBlock('Schedule', 'run', [{ ns: 'default', vm: 'demo' }], vms)).toMatch(NEEDS);
    expect(controlBlock('Snapshot', 'restore', [{ ns: 'default', vm: 'demo', kind: 'vm-state' }], vms)).toMatch(NEEDS);
    expect(controlBlock('Snapshot', 'restore', [{ ns: 'default', vm: 'demo', kind: 'disk' }], vms)).toBe('');
    expect(controlBlock('Snapshot', 'delete', [{ ns: 'default', vm: 'demo', kind: 'vm-state' }], vms)).toBe('');
  });

  it('greys out a checkpoint restore on the snapshots page and says why', () => {
    const bar = createElement(ActionBar, { res: { kind: 'Snapshot', acts: ['restore'] }, row: { id: 'x', ns: 'default', name: 's', vm: 'demo', kind: 'vm-state', status: 'Ready' }, role: 'admin', onAct() {}, shown: 2 });
    const html = renderToStaticMarkup(createElement(VmRowsContext.Provider, { value: vms }, bar));
    expect(html).toContain('disabled');
    expect(html).toMatch(NEEDS);
  });
});
