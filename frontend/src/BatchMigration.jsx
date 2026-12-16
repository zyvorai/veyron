import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { canMutate, normRole } from './roles.js';
import { BATCH_NOTE, blockerText, canStart, isStale, itemLine, mapBatch, planBody, planFields, planSummary } from './batchMigration.js';

/** Batch live migration, above the table on the Batch migration page. */
export function BatchMigration({ role, onToast, onChanged }) {
  const mutate = canMutate(role);
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ rows: null, error: '' });
  const [plan, setPlan] = useState(null);
  const [body, setBody] = useState(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    try {
      setState({ rows: (await api.listBatchMigrations()).map(mapBatch), error: '' });
    } catch (e) {
      setState({ rows: null, error: e.message || String(e) });
    }
  }, []);

  useEffect(() => {
    load();
    const t = setInterval(load, 10_000);
    return () => clearInterval(t);
  }, [load]);

  const refresh = async () => {
    await load();
    onChanged?.();
  };

  const doPlan = async (b) => {
    setBusy(true);
    try {
      setPlan(await api.planBatchMigration(b));
      setBody(b);
    } catch (e) {
      onToast?.(e.message || String(e), true);
    } finally {
      setBusy(false);
    }
  };

  const ask = async () => {
    const form = await askForm({
      title: 'Plan a batch migration',
      message: 'This is a dry run: nothing moves until you confirm the plan.',
      confirmLabel: 'Run dry run',
      fields: planFields(),
    });
    if (form) await doPlan(planBody(form));
  };

  const start = async () => {
    try {
      const done = await confirmDestroy(
        {
          title: `Migrate ${plan.summary.ok} Machines?`,
          message: `${planSummary(plan)} Each Machine moves to the node shown in the plan. ${BATCH_NOTE}`,
          confirmLabel: 'Start migrating',
        },
        (d) => d.startBatchMigration({ ...body, plan_hash: plan.plan_hash }),
      );
      if (done) {
        setPlan(null);
        await refresh();
        onToast?.('Batch started. veyron-api advances it; abort stops new migrations.');
      }
    } catch (e) {
      if (isStale(e)) {
        onToast?.('The fleet changed since the plan was made. Review the new plan before confirming.', true);
        await doPlan(body);
      } else onToast?.(e.message || String(e), true);
    }
  };

  const abort = async (b) => {
    try {
      const done = await confirmDestroy(
        {
          title: `Abort batch ${b.id}?`,
          message: 'No new migrations start. Migrations already running finish by themselves; abort does not stop them.',
          confirmLabel: 'Abort batch',
        },
        (d) => d.abortBatchMigration(b.id),
      );
      if (done) await refresh();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const { rows, error } = state;
  return (
    <section className="page-snap-banner" aria-label="Batch migration">
      <div className="snap-banner warn">
        <b>Batch migration</b>
        <p>{BATCH_NOTE}</p>
        {error && <p role="alert">Couldn’t load batches. {error}</p>}
        {mutate && (
          <div className="snap-banner-acts">
            <button type="button" className="btn sm secondary" disabled={busy} onClick={ask}>
              {busy ? 'Planning…' : 'Plan a batch (dry run)'}
            </button>
          </div>
        )}
        {plan && (
          <div>
            <p>
              <b>Dry run.</b> {planSummary(plan)} Plan hash <span className="mono">{plan.plan_hash.slice(0, 12)}</span>.
            </p>
            {plan.items.map((i) => (
              <p key={`${i.namespace}/${i.name}`}>
                <span className="mono">{i.namespace}/{i.name}</span> {i.source_node || '?'} to {i.target_node || '—'}:{' '}
                {i.verdict === 'ok' ? 'can migrate' : `blocked. ${blockerText(i)}`}
              </p>
            ))}
            {!admin && <p>Only an admin can start a batch.</p>}
            <div className="snap-banner-acts">
              <button type="button" className="btn sm" disabled={!admin || !canStart(plan)} onClick={start}>
                Confirm and start
              </button>
              <button type="button" className="btn sm secondary" onClick={() => setPlan(null)}>
                Discard plan
              </button>
            </div>
          </div>
        )}
        {rows?.length === 0 && !plan && <p>No batches yet.</p>}
        {rows?.map((b) => (
          <div key={b.id}>
            <p>
              <span className="mono">{b.id}</span>: {b.status}
              {b.abortRequested ? ' (abort requested)' : ''}, {b.done} done, {b.failed} failed, started {b.age} by {b.by}.
            </p>
            {b.items.map((i) => (
              <p key={`${i.namespace}/${i.name}`}>
                {itemLine(i)}
                {i.rollback ? <> To move it back: <span className="mono">{i.rollback.command}</span></> : null}
              </p>
            ))}
            {admin && b.running && (
              <button type="button" className="btn sm secondary" onClick={() => abort(b)}>
                Abort
              </button>
            )}
          </div>
        ))}
      </div>
    </section>
  );
}
