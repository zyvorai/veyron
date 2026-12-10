import { useEffect, useRef, useState } from 'react';
import RFB from '@novnc/novnc';
import { api, healthApi, wsUrl } from './api.js';
import { consoleLinkProblem } from './consoleHint.js';
import { typedKeys } from './consoleKeys.js';

/** Live noVNC viewer for a Kairon machine (ticket → /vnc WebSocket). */
export function VncConsole({ vm }) {
  const hostRef = useRef(null);
  const rfbRef = useRef(null);
  const [status, setStatus] = useState('Connecting…');
  const [err, setErr] = useState('');
  const [live, setLive] = useState(false);
  const [note, setNote] = useState('');

  useEffect(() => {
    let cancelled = false;
    let rfb = null;
    let connected = false;

    (async () => {
      try {
        setErr('');
        setStatus('Requesting console ticket…');
        const { ticket } = await api.wsTicket();
        if (cancelled || !hostRef.current) return;
        const ns = encodeURIComponent(vm.ns || 'default');
        const name = encodeURIComponent(vm.name);
        const url = wsUrl(`/api/v1/vms/${ns}/${name}/vnc?ticket=${encodeURIComponent(ticket)}`);
        setStatus('Opening VNC…');
        rfb = new RFB(hostRef.current, url);
        rfb.scaleViewport = true;
        rfb.resizeSession = true;
        rfb.background = '#0b0b0d';
        rfb.addEventListener('connect', () => {
          connected = true;
          if (!cancelled) {
            setStatus('');
            setLive(true);
          }
        });
        rfb.addEventListener('disconnect', async (e) => {
          if (cancelled) return;
          setLive(false);
          const clean = e?.detail?.clean;
          setStatus(clean ? 'Disconnected' : 'Connection lost');
          if (clean) return;
          setErr('VNC session ended unexpectedly. Is the VM running?');
          if (connected) return;
          // Never connected: the usual cause is a console link that was never set up, not a stopped VM.
          let why = '';
          try {
            why = consoleLinkProblem(await healthApi.checks());
          } catch {
            /* keep the generic message */
          }
          if (why && !cancelled) setErr(`${why} See Operations → Health.`);
        });
        rfb.addEventListener('credentialsrequired', () => {
          try {
            rfb.sendCredentials({ password: '' });
          } catch {
            /* ignore */
          }
        });
        rfbRef.current = rfb;
      } catch (e) {
        if (!cancelled) {
          setStatus('');
          setErr(e.message || String(e));
        }
      }
    })();

    return () => {
      cancelled = true;
      try {
        rfb?.disconnect();
      } catch {
        /* ignore */
      }
      rfbRef.current = null;
    };
  }, [vm.ns, vm.name]);

  const typeClipboard = async () => {
    setNote('');
    try {
      const text = await navigator.clipboard.readText();
      const { keys, skipped, cut } = typedKeys(text);
      if (!keys.length) {
        setNote('The clipboard has no text to type');
        return;
      }
      for (const k of keys) rfbRef.current?.sendKey(k);
      const bits = [skipped ? `${skipped} character${skipped === 1 ? '' : 's'} not typeable` : '', cut ? `${cut} past the limit` : ''].filter(Boolean);
      setNote(`Typed ${keys.length} character${keys.length === 1 ? '' : 's'}${bits.length ? ` (${bits.join(', ')})` : ''}`);
    } catch {
      setNote('Allow clipboard access in the browser to type from it');
    }
  };

  return (
    <div className="console">
      {live && (
        <div className="console-keys">
          {note && <span className="console-keys-note">{note}</span>}
          <button className="btn" onClick={() => rfbRef.current?.sendCtrlAltDel()} title="Send Ctrl+Alt+Del to the machine, e.g. for a Windows sign-in">
            Ctrl+Alt+Del
          </button>
          <button className="btn" onClick={typeClipboard} title="Type the text on your clipboard into the machine, one key at a time">
            Type clipboard
          </button>
        </div>
      )}
      <div className="console-canvas" ref={hostRef} />
      {(status || err) && (
        <div className="console-status">
          {err ? (
            <>
              <div style={{ color: '#ff7b72', marginBottom: 8 }}>{err}</div>
              <div>
                Guest: {vm.os || '—'} · IP: {vm.ip || '—'} · Status: {vm.status || '—'}
              </div>
            </>
          ) : (
            status
          )}
        </div>
      )}
    </div>
  );
}
