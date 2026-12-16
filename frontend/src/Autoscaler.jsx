import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { AUTOSCALER_NOTE, basicsFields, decisionSummary, mapHistory, mapPolicy, policyBody, settingsFields } from './autoscaler.js';

/** VM autoscaler policies and their decision history, above the table on the Autoscaler page. */
export function Autoscaler({ role, onToast, onChanged }) {
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ rows: null, history: [], status: null, error: '' });
  const [busy, setBusy] = useState('');

  const load = useCallback(async () => {
    try {
      const [policies, history, status] = await Promise.all([
        api.listAutoscalerPolicies(),
        api.autoscalerHistory().catch(() => []),
        api.autoscalerStatus().catch(() => null),
      ]);
      setState({ rows: policies.map(mapPolicy), history: history.slice(0, 10).map(mapHistory), status, error: '' });
    } catch (e) {
      setState({ rows: null, history: [], status: null, error: e.message || String(e) });
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const refresh = async () => {
    await load();
    onChanged?.();
  };
  const fail = (e) => onToast?.(e.message || String(e), true);

  const create = async () => {
    const basics = await askForm({ title: 'New autoscaler policy', message: AUTOSCALER_NOTE, confirmLabel: 'Next', fields: basicsFields() });
    if (!basics) return;
    const form = await askForm({ title: `Settings for ${basics.name}`, confirmLabel: 'Create policy', fields: settingsFields(basics.kind) });
    if (!form) return;
    try {
      await api.createAutoscalerPolicy(policyBody(basics, form));
      await refresh();
      onToast?.(`Policy ${basics.name} created. Use Evaluate to see what it would do.`);
    } catch (e) {
      fail(e);
    }
  };

  const evaluate = async (p) => {
    setBusy(p.name);
    try {
      onToast?.(decisionSummary(await api.evaluateAutoscalerPolicy(p.name)));
    } catch (e) {
      // With no utilisation source the server answers 503 and says why; show that, not a number.
      fail(e);
    } finally {
      setBusy('');
    }
  };

  const pause = async (p) => {
    try {
      await api.pauseAutoscalerPolicy(p.name, !p.paused);
      await refresh();
    } catch (e) {
      fail(e);
    }
  };

  const setMode = async (p) => {
    try {
      await api.updateAutoscalerPolicy(p.name, { ...p.raw, mode: p.mode === 'enforce' ? 'dry-run' : 'enforce' });
      await refresh();
    } catch (e) {
      fail(e);
    }
  };

  const remove = async (p) => {
    try {
      const done = await confirmDestroy(
        { title: `Delete policy ${p.name}?`, message: 'The policy and its decision history are removed. The target keeps its current size.' },
        (d) => d.deleteAutoscalerPolicy(p.name),
      );
      if (done) await refresh();
    } catch (e) {
      fail(e);
    }
  };

  const { rows, history, status, error } = state;
  return (
    <section className="page-snap-banner" aria-label="VM autoscaler">
      <div className="snap-banner info">
        <b>VM autoscaler</b>
        {error && <p role="alert">Couldn’t load policies. {error}</p>}
        {!error && rows === null && <p>Loading…</p>}
        {status && !status.utilisation_available && (
          <p role="status">No utilisation source: {status.utilisation_reason} Schedule windows still work.</p>
        )}
        {rows?.length === 0 && <p>No policies yet. {AUTOSCALER_NOTE}</p>}
        {rows?.map((p) => (
          <div key={p.name}>
            <p>
              <span className="mono">{p.name}</span> ({p.status.toLowerCase()}) on <span className="mono">{p.target}</span>, {p.bounds}.
              Signals: {p.signals}
            </p>
            <button type="button" className="btn sm secondary" disabled={busy === p.name} onClick={() => evaluate(p)}>
              {busy === p.name ? 'Evaluating…' : 'Evaluate'}
            </button>{' '}
            {admin && (
              <>
                <button type="button" className="btn sm secondary" onClick={() => pause(p)}>
                  {p.paused ? 'Resume' : 'Pause'}
                </button>{' '}
                <button type="button" className="btn sm secondary" onClick={() => setMode(p)}>
                  {p.mode === 'enforce' ? 'Switch to dry-run' : 'Switch to enforce'}
                </button>{' '}
                <button type="button" className="btn sm secondary" onClick={() => remove(p)}>
                  Delete
                </button>
              </>
            )}
          </div>
        ))}
        {history.length > 0 && (
          <>
            <b>Recent decisions</b>
            {history.map((h, i) => (
              <p key={`${h.at}-${i}`}>
                {h.at} <span className="mono">{h.policy}</span> {h.outcome}: {h.action}. {h.reason}
              </p>
            ))}
          </>
        )}
        {admin && (
          <div className="snap-banner-acts">
            <button type="button" className="btn sm secondary" onClick={create}>
              New policy
            </button>
          </div>
        )}
      </div>
    </section>
  );
}
