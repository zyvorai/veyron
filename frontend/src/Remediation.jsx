import { useCallback, useEffect, useState } from 'react';
import { Power, Siren } from 'lucide-react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { canMutate, normRole } from './roles.js';
import { PageHero } from './PageHero.jsx';
import {
  REMEDIATION_NOTE, REMEDIATION_WARNING, enableBody, enableFields, engineInfo, engineLine, outcomeInfo, toggledRule,
  ruleLimits, whyLabel,
} from './remediation.js';
import './maintenance.css';

/** Operations > Remediation: the kill switch, the rules and the decision log. Mock-only. */
export function RemediationPage({ role, onToast }) {
  const admin = normRole(role) === 'admin';
  const mutate = canMutate(role);
  const [state, setState] = useState({ data: null, err: '', busy: true });
  const [preview, setPreview] = useState(null);

  const load = useCallback(async () => {
    try {
      const data = await api.remediationStatus();
      setState({ data, err: '', busy: false });
    } catch (e) {
      setState((s) => ({ ...s, err: e.message || String(e), busy: false }));
    }
  }, []);

  useEffect(() => {
    load();
    const t = setInterval(load, 10_000);
    return () => clearInterval(t);
  }, [load]);

  const fail = (e) => onToast?.(e.message || String(e), true);

  const kill = async () => {
    try {
      await api.remediationKill({ reason: 'Switched off in the console' });
      onToast?.('Remediation is OFF.');
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const enable = async (mode) => {
    try {
      if (mode === 'live') {
        const form = await askForm({
          title: 'Turn remediation on, live',
          message: REMEDIATION_WARNING,
          confirmLabel: 'Continue',
          fields: enableFields(),
        });
        if (!form) return;
        const done = await confirmDestroy(
          {
            title: 'Let the engine act on its own?',
            message: `Matching rules will restart and start machines without asking. ${REMEDIATION_NOTE}`,
            confirmLabel: 'Go live',
          },
          (d) => d.enableRemediation(enableBody('live', form)),
        );
        if (done) await load();
      } else {
        await api.enableRemediationDryRun();
        await load();
      }
    } catch (e) {
      fail(e);
    }
  };

  const toggle = async (row) => {
    try {
      await api.putRemediationRule(row.name, toggledRule(row, !row.enabled));
      await load();
    } catch (e) {
      fail(e);
    }
  };

  const remove = async (row) => {
    try {
      const done = await confirmDestroy(
        { title: `Delete rule ${row.name}?`, message: 'The rule stops running. Past decisions stay in the log.', confirmLabel: 'Delete rule' },
        (d) => d.deleteRemediationRule(row.name),
      );
      if (done) await load();
    } catch (e) {
      fail(e);
    }
  };

  const dryrun = async () => {
    try {
      setPreview(await api.remediationDryrun());
    } catch (e) {
      fail(e);
    }
  };

  const { data, err, busy } = state;
  const eng = data?.engine;
  const info = engineInfo(eng?.state);
  return (
    <div className="chapter-page mt-page">
      <PageHero
        kicker="Operations"
        title="Remediation"
        lede="Rules that act on a sick machine for you: restart it, start it, run the repair step, scale, or tell someone. Off until an Admin turns it on. It never deletes, fences or migrates."
        onRefresh={load}
        busy={busy}
      />
      {err && <div className="ops-err page-err">{err}</div>}
      <div className="mt-inner">
        <section className="mt-card" role="status" aria-live="polite">
          <h3><Siren size={16} /> Engine <span className={`badge-pill ${info.tone}`}>{info.label}</span></h3>
          <p>{info.hint}</p>
          {eng?.tripped && (
            <p className="mt-hint">
              Tripped at {eng.tripped.at}: {eng.tripped.reason} ({eng.tripped.failures} in a row). Fix the cause, then turn it on again.
            </p>
          )}
          <p className="mt-hint">{engineLine(eng)} {data?.label || REMEDIATION_NOTE}</p>
          <div className="acts">
            <button
              type="button"
              className="btn"
              style={{ fontSize: 22, padding: '18px 36px', fontWeight: 700 }}
              disabled={!admin || !eng?.enabled}
              onClick={kill}
              title={admin ? 'Switch the engine off now' : 'Only an admin can use the kill switch'}
            >
              <Power size={22} /> KILL SWITCH: turn off
            </button>
            <button type="button" className="btn secondary" disabled={!admin} onClick={() => enable('dry-run')}>
              Turn on: dry run
            </button>
            <button type="button" className="btn secondary" disabled={!admin} onClick={() => enable('live')}>
              Turn on: live…
            </button>
            {mutate && (
              <button type="button" className="btn secondary" onClick={dryrun}>
                What would it do now?
              </button>
            )}
          </div>
          {!admin && <p className="mt-hint">Only an admin can turn the engine on or off or change rules.</p>}
        </section>

        {preview && (
          <section className="mt-card">
            <h3>Preview (nothing was changed)</h3>
            <p className="mt-hint">{preview.note}</p>
            {preview.report.decisions.length === 0 && <p>Nothing would happen right now.</p>}
            {preview.report.decisions.map((d) => (
              <p key={d.id}><span className="mono">{d.namespace}/{d.name}</span> {d.detail}{d.warning ? ` Warning: ${d.warning}` : ''}</p>
            ))}
            {preview.report.waiting.map((w) => (
              <p key={`${w.rule}${w.machine}`} className="mt-hint">
                {w.rule} matches <span className="mono">{w.machine}</span>, about {w.waiting_minutes} more minute(s) before it acts.
              </p>
            ))}
          </section>
        )}

        <section className="mt-card">
          <h3>Rules</h3>
          {data && data.rules.length === 0 && (
            <p className="mt-hint">No rules yet. Add one with <span className="mono">veyron remediation-rules --apply rule.yaml</span> or PUT /api/v1/remediation/rules/NAME.</p>
          )}
          {data && data.rules.length > 0 && (
            <table className="mt-table">
              <thead><tr><th>Rule</th><th>When</th><th>Then</th><th>Approval</th><th>Scope</th><th>Own limits</th><th>On</th><th /></tr></thead>
              <tbody>
                {data.rules.map((r) => (
                  <tr key={r.name}>
                    <td className="mono">{r.name}</td>
                    <td>{r.trigger}</td>
                    <td>{r.action}</td>
                    <td>{r.approval_required ? 'required' : '—'}</td>
                    <td>{r.namespaces.length ? r.namespaces.join(', ') : 'all'}</td>
                    <td>{ruleLimits(r) || '—'}</td>
                    <td><span className={`badge-pill ${r.enabled ? 'ok' : 'info'}`}>{r.enabled ? 'On' : 'Off'}</span></td>
                    <td>
                      {admin && (
                        <div className="acts">
                          <button type="button" className="btn sm secondary" onClick={() => toggle(r)}>{r.enabled ? 'Disable' : 'Enable'}</button>
                          <button type="button" className="btn sm secondary" onClick={() => remove(r)}>Delete…</button>
                        </div>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {data && (
            <p className="mt-hint">
              Limits: {data.limits.max_actions_per_hour}/hour total, {data.limits.max_actions_per_machine_per_hour}/hour per machine,
              {' '}{data.limits.max_concurrent} at once, {data.limits.cooldown_secs}s cooldown, breaker after {data.limits.breaker_failures} failures.
              Never touched: machines labelled <span className="mono">veyron.io/protected=true</span> or <span className="mono">veyron.io/remediation=off</span>,
              and namespaces {data.limits.protected_namespaces.join(', ')}. {data.maintenance_windows}
            </p>
          )}
        </section>

        <section className="mt-card">
          <h3>Decision log</h3>
          {data && data.decisions.length === 0 && <p className="mt-hint">No decisions yet.</p>}
          {data && data.decisions.length > 0 && (
            <table className="mt-table">
              <thead><tr><th>When</th><th>Outcome</th><th>Why</th><th>Rule</th><th>Machine</th><th>Detail</th></tr></thead>
              <tbody>
                {data.decisions.map((d) => {
                  const o = outcomeInfo(d.outcome);
                  return (
                    <tr key={d.id} className={d.outcome === 'skipped' || d.outcome === 'deferred' ? 'skipped' : ''}>
                      <td>{d.at}</td>
                      <td><span className={`badge-pill ${o.tone}`}>{o.label}</span>{d.dry_run ? ' (dry run)' : ''}</td>
                      <td>{whyLabel(d.code)}</td>
                      <td className="mono">{d.rule || '—'}</td>
                      <td className="mono">{d.name ? `${d.namespace}/${d.name}` : '—'}</td>
                      <td>{d.detail}{d.warning ? <span className="mt-hint"> Warning: {d.warning}</span> : null}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </section>
      </div>
    </div>
  );
}
