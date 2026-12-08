import { useContext, useState } from 'react';
import { RoleContext, SavingContext, VmRowsContext } from './roles.js';
import { savingWhy } from './inFlight.js';
import { errorRemedy, remedyFor, splitByRole } from './remedies.js';
import { runRemedy } from './remedyRun.js';
import { useCapabilities } from './SnapshotBanner.jsx';
import './remedy.css';

/** Commands for a person to read, copy and run. The console runs none of them. */
export function Steps({ steps }) {
  const [copied, setCopied] = useState('');
  if (!steps?.length) return null;
  return steps.map((s) => (
    <details className="rem-steps" key={s.title}>
      <summary>{s.title}</summary>
      {s.text && <p>{s.text}</p>}
      {s.command && (
        <>
          <pre className="mono">{s.command}</pre>
          <button
            type="button"
            className="btn sm secondary"
            onClick={() => navigator.clipboard?.writeText(s.command).then(() => setCopied(s.title), () => {})}
          >
            {copied === s.title ? 'Copied' : 'Copy'}
          </button>
          <small> Veyron does not run this.</small>
        </>
      )}
    </details>
  ));
}

/** One remedy: the explanation, the buttons this role may press, and manual steps. */
export function Remedy({ remedy, onChanged, run = runRemedy }) {
  const role = useContext(RoleContext);
  const saving = useContext(SavingContext);
  const waiting = (a) => a.id === 'take-snapshot' && saving.has(`${a.ns || 'default'}/${a.vm}`);
  const [busy, setBusy] = useState('');
  const [result, setResult] = useState(null);
  if (!remedy) return null;
  const { yes, needs, hidden } = splitByRole(role, remedy.actions);

  const press = async (a) => {
    setBusy(a.label);
    setResult(null);
    try {
      const message = await run(a);
      if (message === null || a.id === 'open') return;
      setResult({ message });
      onChanged?.(message, a);
    } catch (e) {
      setResult({ error: true, message: e?.message || String(e) });
      onChanged?.();
    } finally {
      setBusy('');
    }
  };

  return (
    <section className={`rem ${remedy.tone}`} aria-label="What went wrong and what to do">
      <b>{remedy.title}</b>
      <p>{remedy.explain}</p>
      {remedy.said && remedy.said !== '—' && <p className="rem-said">Reported: <span className="mono">{remedy.said}</span></p>}
      {yes.length > 0 && (
        <div className="rem-acts">
          {yes.map((a) => (
            <button
              type="button"
              key={`${a.id}-${a.label}`}
              className={`btn sm ${a.primary ? 'primary' : 'secondary'}`}
              disabled={!!busy || waiting(a)}
              title={waiting(a) ? savingWhy(a.vm) : undefined}
              onClick={() => press(a)}
            >
              {busy === a.label ? 'Working…' : a.label}
            </button>
          ))}
        </div>
      )}
      {yes.some(waiting) && <small className="rem-role">{savingWhy(yes.find(waiting).vm)}</small>}
      {needs && <small className="rem-role">{hidden.join(', ')}: needs the {needs} role.</small>}
      {result && <p className={result.error ? 'rem-err' : 'rem-ok'} role={result.error ? 'alert' : 'status'}>{result.message}</p>}
      <Steps steps={remedy.steps} />
    </section>
  );
}

/** The remedy for a resource row, if anything is wrong with it. */
export function RemedyPanel({ kind, row, vms, onChanged }) {
  const caps = useCapabilities();
  const all = useContext(VmRowsContext);
  const remedy = remedyFor(kind, row, { vms: vms?.length ? vms : all, caps });
  // Keyed by row, so a result shown for one resource never appears on the next.
  return <Remedy key={`${kind}/${row?.id ?? row?.name}`} remedy={remedy} onChanged={onChanged} />;
}

/** Under a failed operation on a machine: what a known server message means and what to do. */
export function ErrorHelp({ message, ns, name, onChanged }) {
  const caps = useCapabilities();
  const vms = useContext(VmRowsContext);
  return <Remedy remedy={message ? errorRemedy(message, { ns, name, caps, vms }) : null} onChanged={onChanged} />;
}
