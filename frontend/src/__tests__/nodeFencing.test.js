import { describe, expect, it } from 'vitest';
import {
  canFence, fenceBody, fenceConfirmText, fenceFields, fenceStatusInfo, isStale, machineVerdict, notReadyLabel, planSummary,
  stepInfo, unfenceBody, unfenceFields,
} from '../nodeFencing.js';
import { validateForm, normalizeField } from '../dialogCore.js';

const form = (fields, values) => validateForm(fields.map(normalizeField), values);

describe('node fencing forms', () => {
  it('needs the typed confirmation and the power-off attestation', () => {
    const fields = fenceFields('worker-3');
    expect(form(fields, { confirm: '', powered_off: 'yes' }).ok).toBe(false);
    expect(form(fields, { confirm: 'fence worker-3', powered_off: 'yes' }).ok).toBe(false);
    expect(form(fields, { confirm: 'FENCE worker-2', powered_off: 'yes' }).ok).toBe(false);
    expect(form(fields, { confirm: 'FENCE worker-3', powered_off: 'no' }).errors.powered_off).toMatch(/off/);
    expect(form(fields, { confirm: ' FENCE worker-3 ', powered_off: 'yes' }).ok).toBe(true);
    expect(fenceConfirmText('n1')).toBe('FENCE n1');
  });

  it('builds the fence body from the plan hash and the form', () => {
    const plan = { plan_hash: 'abc', exclude_protected: true };
    expect(fenceBody({ confirm: 'FENCE n1 ', powered_off: 'yes', reason: ' OPS-9 ' }, plan)).toEqual({
      plan_hash: 'abc',
      confirm: 'FENCE n1',
      node_is_powered_off: true,
      exclude_protected: true,
      reason: 'OPS-9',
    });
    expect(fenceBody({ confirm: 'FENCE n1', powered_off: 'no' }, { plan_hash: 'abc' }).node_is_powered_off).toBe(false);
  });

  it('types UNFENCE for unfence', () => {
    expect(form(unfenceFields('n1'), { confirm: 'FENCE n1' }).ok).toBe(false);
    expect(form(unfenceFields('n1'), { confirm: 'UNFENCE n1' }).ok).toBe(true);
    expect(unfenceBody({ confirm: ' UNFENCE n1' })).toEqual({ confirm: 'UNFENCE n1' });
  });
});

describe('node fencing wording', () => {
  it('words how long a node has been NotReady', () => {
    expect(notReadyLabel(null)).toBe('—');
    expect(notReadyLabel(45)).toBe('45 s');
    expect(notReadyLabel(420)).toBe('7 min');
    expect(notReadyLabel(3 * 3600 + 300)).toBe('3 h 5 min');
    expect(notReadyLabel(5 * 86400)).toBe('5 d');
  });

  it('flags local-storage machines as not restartable', () => {
    expect(machineVerdict({ verdict: 'restartable' }).tone).toBe('ok');
    const v = machineVerdict({ verdict: 'blocked', local_storage: true, reason_code: 'local_storage' });
    expect(v.tone).toBe('err');
    expect(v.label).toMatch(/Local storage/);
    expect(machineVerdict({ verdict: 'blocked', reason_code: 'cpu' }).label).toBe('Not enough CPU');
    expect(machineVerdict({ verdict: 'not_running' }).label).toBe('Not running');
  });

  it('summarises a plan', () => {
    const plan = { items: [{ group: 0 }, { group: 1 }, { group: 1 }], skipped: [{}] };
    expect(planSummary(plan)).toBe('3 machines would restart on other nodes in 2 steps; 1 stays on the node.');
    expect(planSummary({ items: [{ group: 0 }], skipped: [] })).toMatch(/1 machine would restart.*in 1 step; 0 stay/);
    expect(canFence({ plan_hash: 'x' })).toBe(true);
    expect(canFence(null)).toBe(false);
  });

  it('recognises a stale plan and names step and fence states', () => {
    expect(isStale({ status: 409, message: 'the plan changed since the dry run' })).toBe(true);
    expect(isStale({ status: 409, message: 'a fence is still running' })).toBe(false);
    expect(isStale({ status: 400, message: 'plan_hash is required' })).toBe(false);
    expect(stepInfo('placed').tone).toBe('ok');
    expect(stepInfo('failed').tone).toBe('err');
    expect(fenceStatusInfo('halted').tone).toBe('err');
    expect(fenceStatusInfo(null)).toBeNull();
  });
});
