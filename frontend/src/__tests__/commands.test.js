import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi } from '../api.js';
import { DELETE_COMMANDS, deleteCommand, lastCommand, clearCommand, shQuote } from '../commands.js';
import { confirmDestroy, deletePlan } from '../destructive.js';
import { workloadStep, stepQuestion } from '../workloadActions.js';
import { keyAction } from '../dialogCore.js';
import { CommandBlock } from '../CommandShown.jsx';
import { WhyReport } from '../WhyStuck.jsx';

const apiSource = readFileSync(fileURLToPath(new URL('../api.js', import.meta.url)), 'utf8');
// Calls in destructiveApi that do not delete anything.
const NOT_DELETES = [
  'revokeUserSessions', 'revokeAllSessions', 'mfaRemovePasskey', 'mfaReset', 'restoreState', 'restoreBackup', 'rebootNode', 'rebootGuest',
  'disableRdpGuest', 'retryImport', 'applyBalancerMove', 'applyMachineGroup', 'executeChange', 'setWindowPolicy', 'fenceNode', 'unfenceNode',
  'enableRemediation', 'startRestore', 'abortRestore', 'startDiscoveryMigration', 'abortDiscoveryJob', 'resumeDiscoveryJob',
  'startBatchMigration', 'abortBatchMigration', 'publishStatusPage', 'runDrTest', 'promoteContentDraft', 'applyBlueprint',
  'rollbackBlueprintApply', 'hotremoveVolume',
];

describe('the kubectl equivalent of a delete', () => {
  it('is decided for every destructive call', () => {
    for (const method of Object.keys(destructiveApi)) {
      expect(method in DELETE_COMMANDS || NOT_DELETES.includes(method), method).toBe(true);
    }
    for (const method of Object.keys(DELETE_COMMANDS)) expect(destructiveApi[method], method).toBeTypeOf('function');
  });

  it('counts every DELETE request as a delete', () => {
    const block = apiSource.slice(apiSource.indexOf('export const destructiveApi = {'));
    let key = '';
    for (const line of block.split('\n')) {
      key = /^ {2}(\w+):/.exec(line)?.[1] || key;
      if (/method:\s*'DELETE'/.test(line)) expect(Object.keys(DELETE_COMMANDS), key).toContain(key);
    }
  });

  it('quotes every name', () => {
    expect(shQuote("a'; rm -rf /")).toBe("'a'\\''; rm -rf /'");
    expect(deleteCommand('deletePvc', ['n s', '$(x)']).commands).toEqual(["kubectl delete persistentvolumeclaim '$(x)' -n 'n s'"]);
  });

  it('says so when kubectl cannot do the same', () => {
    const user = deleteCommand('deleteUser', ['bob']);
    expect(user.commands).toEqual([]);
    expect(user.exact).toBe(false);
    expect(user.notes.join()).toMatch(/cannot reproduce/);
    expect(deleteCommand('deleteSnapshot', ['a', 'b']).exact).toBe(false);
    expect(deleteCommand('deletePod', ['a', 'b']).exact).toBe(true);
  });

  it('is in the question before, and shown after, a delete', async () => {
    clearCommand();
    const plan = deletePlan('pods', [{ ns: 'shop', name: 'web-1' }]);
    expect(plan.command.commands).toEqual(['kubectl delete pod web-1 -n shop']);
    const spy = vi.spyOn(destructiveApi, 'deletePod').mockResolvedValue({});
    const ask = vi.fn().mockResolvedValue(true);
    await confirmDestroy(plan, plan.run, { ask });
    expect(ask.mock.calls[0][0].command).toBe(plan.command);
    expect(lastCommand().shown.commands).toEqual(['kubectl delete pod web-1 -n shop']);
    spy.mockRestore();
  });

  it('shows only what succeeded when a later delete fails', async () => {
    clearCommand();
    const spy = vi.spyOn(destructiveApi, 'deletePod').mockResolvedValueOnce({}).mockRejectedValueOnce(new Error('no'));
    const plan = deletePlan('pods', [{ ns: 's', name: 'a' }, { ns: 's', name: 'b' }]);
    await expect(confirmDestroy(plan, plan.run, { ask: async () => true })).rejects.toThrow('no');
    expect(lastCommand().shown.commands).toEqual(['kubectl delete pod a -n s']);
    spy.mockRestore();
  });
});

describe('workload questions', () => {
  it('fetch the command from the server for the same action', async () => {
    const spy = vi.spyOn(api, 'workloadCommand').mockResolvedValue({ commands: ['x'] });
    const step = workloadStep('stop', { ns: 'a', name: 'w', type: 'Deployment', replicas: 2 });
    await stepQuestion(step, api).command();
    expect(spy).toHaveBeenCalledWith('a', 'Deployment', 'w', 'stop', undefined);
    spy.mockRestore();
  });

  it('does not let Enter on "Show the command" confirm the dialog', () => {
    expect(keyAction('Enter', 'summary')).toBeNull();
  });
});

describe('rendering', () => {
  it('marks a command that is not exact and escapes it', () => {
    const html = renderToStaticMarkup(createElement(CommandBlock, { shown: { commands: ['a <b>'], exact: false, notes: ['why'] } }));
    expect(html).toContain('Not an exact equivalent');
    expect(html).toContain('a &lt;b&gt;');
  });

  it('shows the evidence open when the cause is unknown, and failed reads', () => {
    const html = renderToStaticMarkup(createElement(WhyReport, {
      report: {
        verdict: 'stuck',
        findings: [{ problem: 'pending', pods: ['p'], cause_known: false, sentence: 'Why is unknown.', fix: 'Look.', evidence: [{ source: 'event', text: 'E' }] }],
        read_errors: ['events: forbidden'],
      },
    }));
    expect(html).toContain('<details open="">');
    expect(html).toContain('Cause unknown');
    expect(html).toContain('events: forbidden');
  });
});
