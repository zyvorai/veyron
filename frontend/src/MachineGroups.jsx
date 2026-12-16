import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm, askText, askConfirm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import {
  ACTIONS, DESTRUCTIVE, GROUP_NOTE, compareFields, compareTable, groupBody, groupFields, plannedCount,
  reportLines, runSummary, selectorText,
} from './machineGroups.js';

/** Machine groups with bulk actions, and machine compare. Changing them needs write access. */
export function MachineGroups({ role, onToast, onChanged }) {
  const canEdit = ['admin', 'write'].includes(normRole(role));
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ groups: null, error: '' });
  const [busy, setBusy] = useState('');
  const [cmp, setCmp] = useState(null);
  const [diffOnly, setDiffOnly] = useState(false);

  const load = useCallback(async () => {
    try {
      const r = await api.listMachineGroups();
      setState({ groups: r.groups || [], error: '' });
    } catch (e) {
      setState({ groups: null, error: e.message || String(e) });
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const fail = (e) => onToast?.(e.message || String(e), true);
  const refresh = async () => {
    await load();
    onChanged?.();
  };

  const create = async () => {
    const form = await askForm({ title: 'New machine group', message: GROUP_NOTE, confirmLabel: 'Create group', fields: groupFields() });
    if (!form) return;
    try {
      await api.createMachineGroup(groupBody(form));
      await refresh();
      onToast?.(`Machine group ${form.name} created`);
    } catch (e) {
      fail(e);
    }
  };

  const edit = async (g) => {
    const form = await askForm({
      title: `Edit ${g.name}`,
      confirmLabel: 'Save',
      fields: groupFields({
        ...g, name: g.name, selector: selectorText(g.selector), names: (g.names || []).join(', '),
      }),
    });
    if (!form) return;
    try {
      await api.updateMachineGroup(g.name, groupBody({ ...form, name: g.name }));
      await refresh();
    } catch (e) {
      fail(e);
    }
  };

  const showMembers = async (g) => {
    try {
      const r = await api.getMachineGroup(g.name);
      const lines = (r.members || []).map((m) => `${m.name}: ${m.status}${m.protected ? ' (protected)' : ''}`);
      (r.missing || []).forEach((n) => lines.push(`${n}: not found`));
      await askConfirm({ title: `${g.name}: ${r.members?.length || 0} machines`, message: lines.join('\n') || 'No machines match yet.', confirmLabel: 'Close' });
    } catch (e) {
      fail(e);
    }
  };

  const run = async (g, action) => {
    const verb = ACTIONS.find((a) => a.value === action)?.verb || action;
    setBusy(`${g.name}/${action}`);
    try {
      const plan = await api.previewMachineGroup(g.name, action);
      const n = plannedCount(plan);
      const body = reportLines(plan).join('\n');
      if (n === 0) {
        await askConfirm({ title: `Nothing to ${action} in ${g.name}`, message: body || 'The group has no machines.', confirmLabel: 'Close' });
        return;
      }
      const title = `${verb} ${n} machine${n === 1 ? '' : 's'} in ${g.name}?`;
      let report;
      if (DESTRUCTIVE.has(action)) {
        // The group name must be typed; confirmDestroy is still the only door to the destructive call.
        const ask = async ({ message }) =>
          (await askText({
            title,
            message: `${message}\n\nType ${g.name} to confirm.`,
            placeholder: g.name,
            confirmLabel: verb,
            validate: (v) => (v === g.name ? null : `Type ${g.name}`),
          })) === g.name;
        let applied = null;
        const done = await confirmDestroy(
          { title, message: body, confirmLabel: verb },
          async (d) => {
            applied = await d.applyMachineGroup(g.name, action, g.name);
          },
          { ask },
        );
        if (!done) return;
        report = applied;
      } else {
        if (!(await askConfirm({ title, message: body, confirmLabel: verb }))) return;
        report = await api.runMachineGroup(g.name, action);
      }
      onToast?.(runSummary(report), report.failed > 0);
      onChanged?.();
    } catch (e) {
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const remove = async (g) => {
    try {
      const done = await confirmDestroy(
        { title: `Delete machine group ${g.name}?`, message: 'Only the group is deleted. Its machines are left as they are.' },
        (d) => d.deleteMachineGroup(g.name),
      );
      if (done) await refresh();
    } catch (e) {
      fail(e);
    }
  };

  const compare = async () => {
    const form = await askForm({ title: 'Compare machines', confirmLabel: 'Compare', fields: compareFields(state.groups?.[0]?.namespace || '') });
    if (!form) return;
    try {
      setCmp(await api.compareMachines(form.names, form.namespace));
    } catch (e) {
      fail(e);
    }
  };

  const { groups, error } = state;
  const table = cmp ? compareTable(cmp, diffOnly) : null;
  return (
    <section className="page-snap-banner" aria-label="Machine groups">
      <div className="snap-banner info">
        <b>Machine groups</b>
        {error && <p role="alert">Couldn’t load machine groups. {error}</p>}
        {!error && groups === null && <p>Loading…</p>}
        {groups?.length === 0 && <p>No machine groups. {GROUP_NOTE}</p>}
        {groups?.map((g) => (
          <div key={g.name}>
            <p>
              <span className="mono">{g.name}</span> in <span className="mono">{g.namespace}</span>
              {Object.keys(g.selector || {}).length > 0 && <>, labels <span className="mono">{selectorText(g.selector)}</span></>}
              {g.names?.length > 0 && <>, named <span className="mono">{g.names.join(', ')}</span></>}
              . Up to {g.concurrency} at once.{g.description ? ` ${g.description}` : ''}
            </p>
            <div className="snap-banner-acts">
              <button type="button" className="btn sm secondary" onClick={() => showMembers(g)}>Members</button>
              {canEdit && ACTIONS.filter((a) => a.value !== 'delete' || admin).map((a) => (
                <button key={a.value} type="button" className="btn sm secondary" disabled={busy === `${g.name}/${a.value}`} onClick={() => run(g, a.value)}>
                  {busy === `${g.name}/${a.value}` ? 'Working…' : a.label}
                </button>
              ))}
              {canEdit && <button type="button" className="btn sm secondary" onClick={() => edit(g)}>Edit</button>}
              {canEdit && <button type="button" className="btn sm secondary" onClick={() => remove(g)}>Delete group</button>}
            </div>
          </div>
        ))}
        <div className="snap-banner-acts">
          {canEdit && <button type="button" className="btn sm secondary" onClick={create}>New machine group</button>}
          <button type="button" className="btn sm secondary" onClick={compare}>Compare machines</button>
        </div>
        {!canEdit && <small>Only a user with write access can change groups or run actions on them.</small>}
        {table && (
          <div aria-label="Machine comparison">
            <p>
              {cmp.differences} row{cmp.differences === 1 ? '' : 's'} differ.{' '}
              <label>
                <input type="checkbox" checked={diffOnly} onChange={(e) => setDiffOnly(e.target.checked)} /> Differences only
              </label>{' '}
              <button type="button" className="btn sm secondary" onClick={() => setCmp(null)}>Close</button>
            </p>
            <table>
              <thead>
                <tr>{table.heads.map((h, i) => <th key={i}>{h}</th>)}</tr>
              </thead>
              <tbody>
                {table.rows.map((r) => (
                  <tr key={r.key} className={r.same ? '' : 'diff'}>
                    <th scope="row">{r.section}: {r.field}{r.same ? '' : ' *'}</th>
                    {r.values.map((v, i) => <td key={i} className="mono">{v}</td>)}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </section>
  );
}
