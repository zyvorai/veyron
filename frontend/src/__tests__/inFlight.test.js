import { describe, it, expect } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { savingBlock, savingKeys, whileSaving } from '../inFlight.js';
import { snapshotFailure } from '../snapshotCaps.js';
import { Remedy } from '../RemedyPanel.jsx';
import { ActionBar } from '../Inspector.jsx';
import { SavingContext } from '../roles.js';

const saving = savingKeys([{ ns: 'default', vm: 'qa', status: 'Saving' }, { ns: 'default', vm: 'ok', status: 'Ready' }]);
const inContext = (el) => renderToStaticMarkup(createElement(SavingContext.Provider, { value: saving }, el));

describe('a snapshot still being saved', () => {
  it('keeps its machine busy, and only that one', () => {
    expect([...saving]).toEqual(['default/qa']);
    expect(savingBlock('VirtualMachine', 'snapshot', [{ ns: 'default', name: 'qa' }], saving)).toMatch(/still being saved/);
    expect(savingBlock('VirtualMachine', 'snapshot', [{ ns: 'default', name: 'ok' }], saving)).toBe('');
    expect(savingBlock('Snapshot', 'restore', [{ ns: 'default', vm: 'qa', status: 'Ready' }], saving)).toMatch(/qa/);
  });

  it('turns off the button on the VM page and in a fix panel', () => {
    const bar = createElement(ActionBar, { res: { kind: 'VirtualMachine', acts: ['snapshot'] }, row: { id: 'default/qa', ns: 'default', name: 'qa', status: 'Running' }, role: 'admin', onAct() {}, shown: 2 });
    expect(inContext(bar)).toMatch(/disabled=""[^>]*title="A snapshot of qa/);
    const remedy = { tone: 'err', title: 't', explain: 'e', steps: [], actions: [{ id: 'take-snapshot', label: 'Take a checkpoint instead', role: 'write', ns: 'default', vm: 'qa' }] };
    expect(inContext(createElement(Remedy, { remedy }))).toMatch(/disabled=""[^>]*title="A snapshot of qa/);
  });

  it('refuses a second request while the first is open', async () => {
    let done;
    const first = whileSaving('default/x', () => new Promise((r) => { done = r; }));
    await expect(whileSaving('default/x', async () => 1)).rejects.toThrow(/already running/);
    done(2);
    await expect(first).resolves.toBe(2);
    await expect(whileSaving('default/x', async () => 3)).resolves.toBe(3);
  });

  it('never calls a cut-off request a failure', () => {
    expect(snapshotFailure({ status: 408, message: 'may still be running' }).title).toBe('Not confirmed yet');
  });
});
