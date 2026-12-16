import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { BALANCER_NOTE, autoLine, balancerHeadline, settingsBody, settingsFields, skippedLine, suggestionLine } from './balancer.js';

/** Balancer summary, suggested moves and settings, above the node table on the Balancer page. */
export function Balancer({ role, onToast, onChanged }) {
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ status: null, sug: null, error: '' });

  const load = useCallback(async () => {
    try {
      const [status, sug] = await Promise.all([api.balancerStatus(), api.balancerSuggestions()]);
      setState({ status, sug, error: '' });
    } catch (e) {
      setState({ status: null, sug: null, error: e.message || String(e) });
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const refresh = async () => {
    await load();
    onChanged?.();
  };

  const apply = async (s) => {
    try {
      const plan = await api.balancerApplyDryRun(s.id);
      const done = await confirmDestroy(
        {
          title: `Move ${s.vm} to ${s.to}?`,
          message: `${plan.wouldDo}. Expected imbalance score ${s.score_before} to ${s.score_after}. It is a live migration; nothing else moves.`,
          confirmLabel: 'Move',
        },
        (d) => d.applyBalancerMove(s.id),
      );
      if (done) {
        onToast?.(`Migration of ${s.vm} started.`);
        await refresh();
      }
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const settings = async () => {
    const form = await askForm({ title: 'Balancer settings', message: BALANCER_NOTE, confirmLabel: 'Save', fields: settingsFields(state.status?.settings) });
    if (!form) return;
    try {
      await api.balancerSettings(settingsBody(form));
      await refresh();
      onToast?.('Balancer settings saved.');
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const resume = async () => {
    try {
      await api.balancerSettings({ resume: true });
      await refresh();
      onToast?.('Automatic moves resumed.');
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const { status, sug, error } = state;
  return (
    <section className="page-snap-banner" aria-label="Balancer">
      <div className="snap-banner info">
        <b>Balancer</b>
        {error && <p role="alert">Couldn’t load the balancer. {error}</p>}
        {!error && !status && <p>Loading…</p>}
        {status && <p>{balancerHeadline(status)}</p>}
        {status && <p>{autoLine(status)}</p>}
        {status?.auto?.halted && admin && (
          <button type="button" className="btn sm secondary" onClick={resume}>
            Resume automatic moves
          </button>
        )}
        {sug?.suggestions?.map((s) => (
          <div key={s.id}>
            <p>{suggestionLine(s)}</p>
            <p className="mono">Safe: {s.safety.checks.join('; ')}</p>
            {admin && (
              <button type="button" className="btn sm secondary" onClick={() => apply(s)}>
                Review and move
              </button>
            )}
          </div>
        ))}
        {sug?.skipped?.length > 0 && (
          <details>
            <summary>{sug.skipped.length} machine(s) the balancer will not move</summary>
            {sug.skipped.map((k) => (
              <p key={k.vm}>{skippedLine(k)}</p>
            ))}
          </details>
        )}
        <p>{BALANCER_NOTE}</p>
        <div className="snap-banner-acts">
          {admin ? (
            <button type="button" className="btn sm secondary" onClick={settings}>
              Settings
            </button>
          ) : (
            <span>Only an admin can change settings or apply moves.</span>
          )}
        </div>
      </div>
    </section>
  );
}
