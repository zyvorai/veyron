import { useCallback, useEffect, useRef, useState } from 'react';
import { api } from './api.js';
import { bannerModel, createNotice, scheduleNote, schedulesBlocked } from './snapshotCaps.js';

let cache = { at: 0, value: null, pending: null };
const TTL_MS = 20000;

/** Capabilities are shared by every banner on screen; refreshed at most every 20 s unless `force`. */
export function loadCapabilities(force = false) {
  const now = Date.now();
  if (!force && cache.value && now - cache.at < TTL_MS) return Promise.resolve(cache.value);
  if (cache.pending) return cache.pending;
  cache.pending = api
    .snapshotCapabilities('all')
    .then((v) => {
      cache = { at: Date.now(), value: v, pending: null };
      return v;
    })
    .catch((e) => {
      cache = { ...cache, pending: null };
      throw e;
    });
  return cache.pending;
}

/** The capabilities plus whether asking for them failed, and a way to ask again. */
export function useCapabilityState() {
  const [state, setState] = useState({ caps: cache.value, failed: false });
  const live = useRef(true);
  const reload = useCallback(
    (force = false) =>
      loadCapabilities(force)
        .then((v) => live.current && setState({ caps: v, failed: false }))
        .catch(() => live.current && setState((s) => ({ ...s, failed: true }))),
    [],
  );
  useEffect(() => {
    live.current = true;
    reload();
    return () => {
      live.current = false;
    };
  }, [reload]);
  return { ...state, reload };
}

/** Whether schedules are known not to work here; only asks while `active`. */
export function useSchedulesBlocked(active) {
  const [blocked, setBlocked] = useState(false);
  useEffect(() => {
    if (!active) return undefined;
    let live = true;
    loadCapabilities()
      .then((caps) => live && setBlocked(schedulesBlocked(caps)))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [active]);
  return active && blocked;
}

export function useCapabilities() {
  return useCapabilityState().caps;
}

function copy(text, done) {
  navigator.clipboard?.writeText(text).then(done, () => {});
}

/** Install commands to read and copy. Nothing here installs anything. */
export function InstallCommands({ snippet, note }) {
  const [copied, setCopied] = useState(false);
  return (
    <>
      <pre className="snap-snippet mono">{snippet}</pre>
      <div className="snap-banner-acts">
        <button
          className="btn sm secondary"
          onClick={() => copy(snippet, () => { setCopied(true); setTimeout(() => setCopied(false), 1500); })}
        >
          {copied ? 'Copied' : 'Copy'}
        </button>
        <small>Run these yourself on a machine with kubectl access. Veyron never installs anything.</small>
      </div>
      {note && <small className="ops-hint">{note}</small>}
    </>
  );
}

/** Snapshots page: what is missing for snapshots, why, and the fix. */
export function SnapshotBanner() {
  const caps = useCapabilities();
  const [open, setOpen] = useState(false);
  const m = bannerModel(caps);
  if (!m) return null;
  return (
    <div className={`snap-banner ${m.tone}`} role="note">
      <b>{m.title}</b>
      {m.why && <p>{m.why}</p>}
      <p>{m.fix}</p>
      {m.snippet && (
        <>
          <button className="btn sm secondary" onClick={() => setOpen(!open)}>
            {open ? 'Hide install commands' : 'Show the install commands'}
          </button>
          {open && <InstallCommands snippet={m.snippet} note={m.note} />}
        </>
      )}
    </div>
  );
}

/** Non-blocking note on the create-machine flow. */
export function SnapshotCreateNotice() {
  const caps = useCapabilities();
  const text = createNotice(caps);
  if (!text) return null;
  return <small className="ops-hint snap-create-note">{text}</small>;
}

/** Note on the schedules page: schedules are disk snapshots only. */
export function ScheduleNote() {
  const caps = useCapabilities();
  const text = scheduleNote(caps);
  if (!text) return null;
  return <div className="snap-banner info" role="note"><p>{text}</p></div>;
}
