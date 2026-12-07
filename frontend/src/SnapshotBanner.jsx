import { useEffect, useState } from 'react';
import { api } from './api.js';
import { bannerModel, createNotice, scheduleNote } from './snapshotCaps.js';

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

export function useCapabilities() {
  const [caps, setCaps] = useState(cache.value);
  useEffect(() => {
    let live = true;
    loadCapabilities()
      .then((v) => live && setCaps(v))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, []);
  return caps;
}

function copy(text, done) {
  navigator.clipboard?.writeText(text).then(done, () => {});
}

/** Explains what is missing for snapshots, why, and the fix, with install commands to copy. Nothing here installs anything. */
export function SnapshotBanner({ ns, name, compact = false }) {
  const caps = useCapabilities();
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const m = bannerModel(caps, { ns, name });
  if (!m) return null;
  return (
    <div className={`snap-banner ${m.tone}`} role="note">
      <b>{m.title}</b>
      {m.why && <p>{m.why}</p>}
      <p>{m.fix}</p>
      {m.snippet && (
        <>
          <button className="btn sm secondary" onClick={() => setOpen(!open)}>
            {open ? 'Hide install commands' : compact ? 'Show install commands' : 'Show the install commands'}
          </button>
          {open && (
            <>
              <pre className="snap-snippet mono">{m.snippet}</pre>
              <div className="snap-banner-acts">
                <button
                  className="btn sm secondary"
                  onClick={() => copy(m.snippet, () => { setCopied(true); setTimeout(() => setCopied(false), 1500); })}
                >
                  {copied ? 'Copied' : 'Copy'}
                </button>
                <small>Run these yourself on a machine with kubectl access. Veyron never installs anything.</small>
              </div>
              {m.note && <small className="ops-hint">{m.note}</small>}
            </>
          )}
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
