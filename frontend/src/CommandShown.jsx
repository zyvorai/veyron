import { useEffect, useState, useSyncExternalStore } from 'react';
import { clearCommand, commandText, lastCommand, subscribeCommand } from './commands.js';

function Copy({ text, label }) {
  const [done, setDone] = useState('');
  const copy = () => navigator.clipboard?.writeText(text).then(() => setDone('Copied'), () => setDone('The browser blocked copying'));
  return <button type="button" className="btn sm secondary" onClick={copy}>{done || label}</button>;
}

/** The commands, whether they are exact, and why not. */
export function CommandBlock({ shown }) {
  const commands = commandText(shown);
  return (
    <div className="cmd-shown">
      {!shown.exact && commands && <p className="cmd-warn"><b>Not an exact equivalent.</b></p>}
      {commands && <pre className="mono">{commands}</pre>}
      {shown.yaml && <pre className="mono">{shown.yaml}</pre>}
      {(shown.notes || []).map((n) => <p key={n} className="cmd-note">{n}</p>)}
      <div className="cmd-acts">
        {commands && <Copy text={commands} label="Copy command" />}
        {shown.yaml && <Copy text={shown.yaml} label="Copy YAML" />}
      </div>
    </div>
  );
}

/** A collapsed "Show the command". `source` is the command, or a function that fetches it when opened. */
export function ShowCommand({ source }) {
  const [open, setOpen] = useState(false);
  const [state, setState] = useState(() => (typeof source === 'function' ? {} : { shown: source }));
  useEffect(() => {
    if (!open || typeof source !== 'function') return undefined;
    let alive = true;
    Promise.resolve(source()).then(
      (shown) => alive && setState({ shown }),
      (e) => alive && setState({ error: e?.message || String(e) }),
    );
    return () => { alive = false; };
  }, [open, source]);
  return (
    <details className="cmd-details" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>Show the command</summary>
      {state.shown ? <CommandBlock shown={state.shown} />
        : <p className="cmd-note" role={state.error ? 'alert' : undefined}>{state.error ? `The command could not be worked out: ${state.error}` : 'Loading…'}</p>}
    </details>
  );
}

/** What was just run, until dismissed. */
export function CommandTray() {
  const current = useSyncExternalStore(subscribeCommand, lastCommand, lastCommand);
  if (!current) return null;
  return (
    <aside className="cmd-tray" aria-label="Command for the last action">
      <div className="cmd-tray-head">
        <b>{current.title}</b>
        <button type="button" className="btn sm secondary" onClick={clearCommand}>Dismiss</button>
      </div>
      <details key={current.title + commandText(current.shown)}>
        <summary>Show the command</summary>
        <CommandBlock shown={current.shown} />
      </details>
    </aside>
  );
}
