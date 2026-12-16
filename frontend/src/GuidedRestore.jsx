import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { canMutate, normRole } from './roles.js';
import { RESTORE_NOTE, canConfirm, isRefused, mapRun, phaseLine, previewSummary, restoreBody, sourceOptions, wizardFields } from './guidedRestore.js';

/** Guided restore wizard above the table on the Guided restore page: source, target, preview, confirm, progress. */
export function GuidedRestore({ role, onToast, onChanged }) {
  const mutate = canMutate(role);
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ rows: null, error: '' });
  const [preview, setPreview] = useState(null);
  const [body, setBody] = useState(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    try {
      setState({ rows: (await api.listRestoreRuns()).map(mapRun), error: '' });
    } catch (e) {
      setState({ rows: null, error: e.message || String(e) });
    }
  }, []);

  useEffect(() => {
    load();
    const t = setInterval(load, 5_000);
    return () => clearInterval(t);
  }, [load]);

  const refresh = async () => {
    await load();
    onChanged?.();
  };

  const doPreview = async (b) => {
    setBusy(true);
    try {
      setPreview(await api.previewRestore(b));
      setBody(b);
    } catch (e) {
      onToast?.(e.message || String(e), true);
    } finally {
      setBusy(false);
    }
  };

  const choose = async () => {
    setBusy(true);
    const [backups, snaps] = await Promise.all([api.listBackups().catch(() => []), api.listSnapshots().catch(() => [])]);
    setBusy(false);
    const options = sourceOptions(backups, snaps);
    if (!options.length) {
      onToast?.('There is no Complete backup or ready disk snapshot to restore from.', true);
      return;
    }
    const form = await askForm({
      title: 'Guided restore',
      message: 'Pick what to restore and name the new machine. Nothing is created until you confirm the preview.',
      confirmLabel: 'Preview',
      fields: wizardFields(options),
    });
    if (form) await doPreview(restoreBody(form));
  };

  const confirm = async () => {
    try {
      const done = await confirmDestroy(
        {
          title: `Restore into new machine ${preview.target_name}?`,
          message: `${previewSummary(preview)} Preview hash ${preview.preview_hash.slice(0, 12)}. ${RESTORE_NOTE}`,
          confirmLabel: 'Start restore',
        },
        (d) => d.startRestore({ ...body, preview_hash: preview.preview_hash }),
      );
      if (done) {
        setPreview(null);
        await refresh();
        onToast?.('Restore started. veyron-api follows it and notifies your channels when it ends.');
      }
    } catch (e) {
      if (isRefused(e)) {
        onToast?.('The restore was refused: something changed or is blocked. Review the new preview.', true);
        await doPreview(body);
      } else onToast?.(e.message || String(e), true);
    }
  };

  const abort = async (r) => {
    try {
      const done = await confirmDestroy(
        {
          title: `Abort restore ${r.id}?`,
          message: r.abortNote || 'Best effort: Kairon cannot interrupt a disk copy that is already running. The new machine is left in place.',
          confirmLabel: 'Abort restore',
        },
        (d) => d.abortRestore(r.id),
      );
      if (done) await refresh();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const { rows, error } = state;
  return (
    <section className="page-snap-banner" aria-label="Guided restore">
      <div className="snap-banner warn">
        <b>Guided restore</b>
        <p>{RESTORE_NOTE}</p>
        {error && <p role="alert">Couldn’t load restores. {error}</p>}
        {mutate && (
          <div className="snap-banner-acts">
            <button type="button" className="btn sm secondary" disabled={busy} onClick={choose}>
              {busy ? 'Working…' : 'Start a guided restore'}
            </button>
          </div>
        )}
        {preview && (
          <div>
            <p>
              <b>Preview.</b> {previewSummary(preview)} Hash <span className="mono">{preview.preview_hash.slice(0, 12)}</span>.
            </p>
            {(preview.will_create || []).map((i) => (
              <p key={`c-${i.kind}-${i.name}`}>Will create {i.kind} <span className="mono">{i.namespace}/{i.name}</span>: {i.detail}</p>
            ))}
            {(preview.already_exists || []).map((i) => (
              <p key={`e-${i.kind}-${i.name}`} role="alert">Already exists: {i.kind} <span className="mono">{i.namespace}/{i.name}</span></p>
            ))}
            {(preview.blockers || []).map((b) => (
              <p key={b.code + b.message} role="alert" className="restore-blocker"><b>Blocker ({b.code}).</b> {b.message}</p>
            ))}
            {(preview.warnings || []).map((w) => (
              <p key={w.code + w.message} className="restore-warning"><b>Warning ({w.code}).</b> {w.message}</p>
            ))}
            {!admin && <p>Only an admin can start a restore.</p>}
            <div className="snap-banner-acts">
              <button type="button" className="btn sm" disabled={!admin || !canConfirm(preview)} onClick={confirm}>
                Confirm hash and start
              </button>
              <button type="button" className="btn sm secondary" disabled={busy} onClick={() => doPreview(body)}>
                Preview again
              </button>
              <button type="button" className="btn sm secondary" onClick={() => setPreview(null)}>
                Discard
              </button>
            </div>
          </div>
        )}
        {rows?.length === 0 && !preview && <p>No guided restores yet.</p>}
        {rows?.map((r) => (
          <div key={r.id}>
            <p>
              <span className="mono">{r.id}</span>: {r.status}, {r.source} into <span className="mono">{r.target}</span>, phase {r.phase}
              {r.abortRequested ? ' (abort requested)' : ''}, started {r.age} by {r.by}.
            </p>
            {r.phases.map((p) => (
              <p key={`${r.id}-${p.name}-${p.started_at}`}>{phaseLine(p)}</p>
            ))}
            {r.message && <p>{r.message}</p>}
            {admin && r.running && (
              <button type="button" className="btn sm secondary" onClick={() => abort(r)}>
                Abort
              </button>
            )}
          </div>
        ))}
      </div>
    </section>
  );
}
