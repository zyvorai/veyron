// "Connect" for one machine: ssh command, ~/.ssh/config block, guest readiness, console link.
// Used on the machine page and in the dialog shown after a machine is created.
import { useEffect, useRef, useState } from 'react';
import { api } from './api.js';
import { connectModel, guestReadiness, templateLoginUser } from './connect.js';

const POLL_MS = 5000;

function CopyBlock({ label, text, disabled }) {
  const [done, setDone] = useState(false);
  return (
    <div className="connect-block">
      <pre className="create-keyconf" aria-label={label}>{text}</pre>
      <button
        type="button"
        className="btn sm secondary"
        disabled={disabled}
        title={disabled ? 'Not complete yet: a part is unknown' : undefined}
        onClick={() => {
          navigator.clipboard?.writeText(text);
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        }}
      >
        {done ? 'Copied' : `Copy ${label}`}
      </button>
    </div>
  );
}

export function ConnectPanel({ ns = 'default', name, status, created, templates, template, onOpenConsole, keyFile }) {
  const [expose, setExpose] = useState(null);
  const [nodes, setNodes] = useState(null);
  const [guest, setGuest] = useState(null);
  const [now, setNow] = useState(() => Date.now());
  const since = useRef(Date.now());

  useEffect(() => {
    let off = false;
    let timer;
    const tick = async () => {
      const [ex, nd, gs] = await Promise.all([
        api.getExpose(ns, name).catch(() => null),
        api.listNodes().catch(() => null),
        status === 'Running' ? api.getGuestStatus(ns, name).catch(() => null) : null,
      ]);
      if (off) return;
      setExpose(ex);
      setNodes(nd);
      setGuest(gs);
      setNow(Date.now());
      // Poll until the guest answers (or the machine is not running) and node and port are read; give up after 15 min.
      const connected = !!(gs && (gs.connected || gs.guest_agent_connected));
      const settled = ex && nd && (status !== 'Running' || connected);
      if (!settled && Date.now() - since.current < 15 * 60 * 1000) timer = setTimeout(tick, POLL_MS);
    };
    tick();
    return () => {
      off = true;
      clearTimeout(timer);
    };
  }, [ns, name, status]);

  const m = connectModel({ name, expose, created, nodes, user: templateLoginUser(templates, template), keyFile });
  const ready = guestReadiness({ status, guest, waitedMs: now - since.current });
  return (
    <section className="connect-panel" aria-label={`Connect to ${name}`}>
      <h3>Connect</h3>
      {ready && (
        <p className={`ops-hint connect-ready connect-${ready.kind}`} role="status">
          <strong>{ready.kind === 'ready' ? 'Ready. ' : ready.kind === 'waiting' || ready.kind === 'late' ? 'Waiting for cloud-init. ' : ''}</strong>
          {ready.text}
        </p>
      )}
      <CopyBlock label="ssh command" text={m.sshCommand} disabled={!m.complete} />
      <CopyBlock label="SSH config" text={m.configBlock} disabled={!m.complete} />
      {m.notes.map((n) => (
        <p key={n} className="ops-hint">{n}</p>
      ))}
      <p className="ops-hint">Change <code>IdentityFile</code> if your private key is saved under another name.</p>
      {onOpenConsole && (
        <button type="button" className="btn sm secondary" onClick={onOpenConsole}>Open console</button>
      )}
    </section>
  );
}
