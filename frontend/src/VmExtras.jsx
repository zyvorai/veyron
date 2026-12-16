import { ErrorHelp, Remedy } from './RemedyPanel.jsx';
import { quiescedMessage } from './snapshotCaps.js';
import { cycleFirst, lostControl } from './attention.js';
import { guestRemedy } from './remedies.js';
import { useEffect, useState } from 'react';
import { HardDrive, ArrowLeftRight, Stethoscope, Wrench, Upload, Download, Snowflake, Network } from 'lucide-react';
import { api, relTime } from './api.js';
import { Meter } from './status.jsx';
import { diskWarning, filesystemNote, guestViewModel } from './vmTabs.js';
import { confirmDestroy } from './destructive.js';
import { useIsAdmin } from './roles.js';
import { askConfirm } from './Dialogs.jsx';

/** Kairon deletes a machine at its maximum age, and on idle when asked to: say so before saving that. */
export function lifecycleWarning(life, name) {
  const when = [
    life.maxHours && `${life.maxHours} hour(s) after it was created, even while it is in use`,
    life.idleMin && life.action === 'Delete' && `after ${life.idleMin} idle minute(s)`,
  ].filter(Boolean);
  if (!when.length) return null;
  return {
    title: `Let ${name} be deleted automatically?`,
    message: `Kairon will delete ${name} ${when.join(', and ')}. A maximum age that has already passed deletes it right away. This cannot be undone.`,
    confirmLabel: 'Save',
  };
}

const label = (k) => String(k).replace(/[_-]+/g, ' ').replace(/^\w/, (c) => c.toUpperCase());

/** Flat key/value rows for an arbitrary guest report; nested lists show their length. */
function Report({ data }) {
  if (data == null) return null;
  if (typeof data !== 'object') return <div className="ops-row"><span>{String(data)}</span></div>;
  const entries = Object.entries(data).filter(([, v]) => v != null && v !== '');
  if (!entries.length) return <small className="ops-hint">Nothing reported.</small>;
  return entries.slice(0, 16).map(([k, v]) => {
    let shown;
    if (Array.isArray(v)) {
      shown = v.length && typeof v[0] !== 'object' ? v.slice(0, 6).join(', ') : `${v.length} item${v.length === 1 ? '' : 's'}`;
    } else if (typeof v === 'object') {
      shown = Object.entries(v)
        .filter(([, x]) => x == null || typeof x !== 'object')
        .slice(0, 4)
        .map(([a, b]) => `${label(a)}: ${b ?? '—'}`)
        .join(' · ') || '…';
    } else if (typeof v === 'boolean') {
      shown = v ? 'Yes' : 'No';
    } else {
      shown = String(v);
    }
    return (
      <div className="ops-row" key={k}>
        <span>{label(k)}</span>
        <span className="mono dim ops-val">{shown}</span>
      </div>
    );
  });
}

/** What to do when a running or stopped machine has no guest agent to talk to. */
function GuestFix({ row, model, status }) {
  if (model.connected) return null;
  const ns = row.ns || 'default';
  const remedy = guestRemedy({ ns, name: row.name, running: model.running, agentEnabled: status.agent_enabled, status: row.status, lost: lostControl(row) });
  return <Remedy remedy={remedy} />;
}

export const GUEST_SLOW_MS = 5000;

/** The Guest tab while the first status call is in flight; slow=true adds the "not ready yet" note and a retry. */
export function GuestChecking({ slow, onRetry }) {
  return (
    <div className="ops">
      <small className="ops-hint">Checking the guest runtime…</small>
      {slow && (
        <>
          <small className="ops-hint" role="status">
            The guest agent is not ready yet, retrying. A freshly created machine can take a minute to report.
          </small>
          <div className="ops-acts">
            <button className="btn sm secondary" onClick={onRetry}>Retry now</button>
          </div>
        </>
      )}
    </div>
  );
}

export function VmGuest({ row }) {
  const ns = row.ns || 'default';
  const name = row.name;
  const [status, setStatus] = useState(null);
  const [fs, setFs] = useState(null);
  const [err, setErr] = useState('');
  const [statusErr, setStatusErr] = useState(null);
  const [attempt, setAttempt] = useState(0);
  const [slow, setSlow] = useState(false);

  // A fresh machine can take a while to answer; after a few seconds say so instead of sitting on "Checking".
  useEffect(() => {
    setSlow(false);
    if (status) return undefined;
    const t = setTimeout(() => setSlow(true), GUEST_SLOW_MS);
    return () => clearTimeout(t);
  }, [attempt, status]);

  useEffect(() => {
    let cancelled = false;
    setStatus(null);
    setStatusErr(null);
    setFs(null);
    setErr('');
    (async () => {
      let stErr = null;
      const [st, f] = await Promise.all([
        api.getGuestStatus(ns, name).catch((e) => {
          stErr = e;
          return null;
        }),
        api.guestFilesystem(ns, name).catch(() => null),
      ]);
      if (cancelled) return;
      setStatusErr(stErr);
      setStatus(st || {});
      setFs(f);
    })();
    return () => {
      cancelled = true;
    };
  }, [ns, name, attempt]);

  if (!status) return <GuestChecking slow={slow} onRetry={() => setAttempt((n) => n + 1)} />;
  const vm = guestViewModel(status, row, statusErr);
  const connected = vm.connected;

  return (
    <div className="ops">
      {err && <div className="ops-err">{err}</div>}
      <ErrorHelp message={err} ns={ns} name={name} />
      <GuestFix row={row} model={vm} status={status} />
      <div className="ops-block">
        <h4>Runtime</h4>
        {vm.problem && (
          <div className="ops-err" role="alert">
            <b>{vm.problem.title}</b>
            <small style={{ display: 'block' }}>{vm.problem.hint}</small>
          </div>
        )}
        {vm.rows.map(([k, v]) => (
          <div className="ops-row" key={k}>
            <span>{k}</span>
            <span className={k === 'Agent' && !connected ? 'dim' : k === 'Agent' ? '' : 'mono dim'}>{v}</span>
          </div>
        ))}
        {vm.hint && <small className="ops-hint">{vm.hint}</small>}
        <div className="ops-acts" style={{ marginTop: 8 }}>
          <button className="btn sm secondary" onClick={() => setAttempt((n) => n + 1)}>
            Retry
          </button>
        </div>
      </div>

      <div className="ops-block">
        <h4>
          <HardDrive size={13} /> Filesystems
        </h4>
        {fs?.available && fs.filesystems?.length ? (
          fs.filesystems.map((f, i) => {
            const pct = f.used_percent ?? f.usage_percent ?? (f.total_bytes ? Math.round((f.used_bytes / f.total_bytes) * 100) : null);
            return (
              <div className="ops-row" key={f.mountpoint || f.mount_point || i}>
                <span>
                  {f.mountpoint || f.mount_point || f.name || `fs-${i}`}
                  <small>{[f.type || f.fstype, f.device].filter(Boolean).join(' · ')}</small>
                </span>
                <span>{pct != null ? <Meter v={Math.round(pct)} /> : '—'}</span>
              </div>
            );
          })
        ) : (
          <small className="ops-hint">{filesystemNote(fs, connected, vm.running)}</small>
        )}
        {diskWarning(fs) && (
          <small className="ops-hint" role="alert" style={{ color: 'var(--warn, #d9822b)' }}>
            {diskWarning(fs)}
          </small>
        )}
      </div>

      <div className="ops-block">
        <small className="ops-hint">Guest health checks and metrics are not available for this machine; {vm.running ? 'open the Console to inspect the guest.' : 'start the machine, then open the Console to inspect it.'}</small>
      </div>
    </div>
  );
}

/** Disks and migrations blocks appended to the VM Ops tab. */
export function VmDisks({ row, onDone }) {
  const ns = row.ns || 'default';
  const name = row.name;
  const [volumes, setVolumes] = useState(null);
  const [migrations, setMigrations] = useState(null);
  const [attach, setAttach] = useState({ volume: '', pvc: '' });
  const [busy, setBusy] = useState('');
  const [err, setErr] = useState('');

  const refresh = async () => {
    const unread = (what) => (e) => {
      setErr(`Could not read ${what}: ${e?.message || e}`);
      return false;
    };
    const [v, m] = await Promise.all([
      api.vmVolumes(ns, name).catch(unread('disks')),
      api.vmMigrations(ns, name).catch(unread('migrations')),
    ]);
    setVolumes(v);
    setMigrations(m);
  };

  useEffect(() => {
    let cancelled = false;
    setVolumes(null);
    setMigrations(null);
    setErr('');
    (async () => {
      await refresh();
      if (cancelled) return;
    })();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ns, name]);

  const run = async (lbl, fn) => {
    setBusy(lbl);
    setErr('');
    try {
      await fn();
      await refresh();
      onDone?.(lbl);
    } catch (e) {
      setErr(e.message || String(e));
    } finally {
      setBusy('');
    }
  };

  return (
    <>
      {err && <div className="ops-err">{err}</div>}
      <ErrorHelp message={err} ns={row.ns} name={row.name} />
      <div className="ops-block">
        <h4>
          <HardDrive size={13} /> Disks
        </h4>
        {volumes === false ? (
          <small className="ops-hint">Disk status is unknown.</small>
        ) : volumes == null ? (
          <small className="ops-hint">Loading…</small>
        ) : volumes.length ? (
          volumes.map((v) => (
            <div className="ops-row" key={v.name}>
              <span>
                {v.name}
                <small>
                  {[v.target, v.hotplugVolume ? 'hotplugged' : null, v.phase].filter(Boolean).join(' · ') || '—'}
                </small>
              </span>
              {v.hotplugVolume && (
                <button
                  className="btn sm secondary"
                  disabled={!!busy || lostControl(row)}
                  title={lostControl(row) ? cycleFirst(name) : undefined}
                  onClick={async () => {
                    await confirmDestroy(
                      { title: `Detach ${v.name}?`, message: `Detach ${v.name} from ${name}? The volume itself is kept.`, confirmLabel: 'Detach' },
                      (d) => run('Detach volume', () => d.hotremoveVolume(ns, name, v.name)),
                    );
                  }}
                >
                  Detach
                </button>
              )}
            </div>
          ))
        ) : (
          <small className="ops-hint">{row.status === 'Running' ? 'No volume status reported.' : 'Disk status appears once the VM runs.'}</small>
        )}
        <small className="ops-hint" style={{ marginTop: 12 }}>Hot-plug an existing claim into the running VM.</small>
        <div className="ops-fields">
          <label>
            Volume name
            <input value={attach.volume} onChange={(e) => setAttach({ ...attach, volume: e.target.value })} placeholder="data-2" />
          </label>
          <label>
            Claim (PVC)
            <input value={attach.pvc} onChange={(e) => setAttach({ ...attach, pvc: e.target.value })} placeholder="my-claim" />
          </label>
        </div>
        <button
          className="btn sm secondary"
          disabled={!!busy || row.status !== 'Running' || lostControl(row) || !attach.volume.trim() || !attach.pvc.trim()}
          title={lostControl(row) ? cycleFirst(name) : row.status !== 'Running' ? 'The VM must be running to hot-plug' : undefined}
          onClick={() =>
            run('Hot-plug volume', async () => {
              await api.hotplugVolume(ns, name, attach.volume.trim(), attach.pvc.trim());
              setAttach({ volume: '', pvc: '' });
            })
          }
        >
          {busy === 'Hot-plug volume' ? 'Attaching…' : 'Hot-plug'}
        </button>
      </div>

      <div className="ops-block">
        <h4>
          <ArrowLeftRight size={13} /> Migrations
        </h4>
        {migrations === false ? (
          <small className="ops-hint">Migrations are unknown.</small>
        ) : migrations == null ? (
          <small className="ops-hint">Loading…</small>
        ) : migrations.length ? (
          migrations.slice(0, 8).map((m, i) => {
            const id = m.metadata?.name || m.name || `mig-${i}`;
            const phase = m.status?.phase || 'Pending';
            const st = m.status?.migrationState || {};
            const done = /succeeded|failed/i.test(phase);
            return (
              <div className="ops-row" key={id}>
                <span>
                  {id}
                  <small>
                    {[phase, st.sourceNode && st.targetNode ? `${st.sourceNode} → ${st.targetNode}` : null, relTime(m.metadata?.creationTimestamp)]
                      .filter((x) => x && x !== '—')
                      .join(' · ')}
                  </small>
                </span>
                {!done && (
                  <button className="btn sm secondary" disabled={!!busy} onClick={() => confirmDestroy(
                    { title: `Cancel migration ${id}?`, message: `Cancel the migration ${id} of ${name}?`, confirmLabel: 'Cancel migration' },
                    (d) => run('Cancel migration', () => d.cancelVmMigration(ns, name, id)),
                  )}>
                    Cancel
                  </button>
                )}
              </div>
            );
          })
        ) : (
          <small className="ops-hint">No migrations for this VM.</small>
        )}
      </div>
    </>
  );
}

/** Kairon/FluxVM relay tools on the VM Ops tab: files, diagnostics, quiesced snapshot, egress, network. */
/**
 * Without `children` this renders every tool in one block. With a render function it hands back the
 * pieces (banner, power, guest, advanced, danger) so the Ops tab can place them in its own groups.
 */
export function VmRelay({ row, children }) {
  const ns = row.ns || 'default';
  const name = row.name;
  const running = row.status === 'Running';
  const lost = lostControl(row);
  const reachable = running && !lost;
  const [path, setPath] = useState('/tmp/');
  const [host, setHost] = useState('');
  const [busy, setBusy] = useState('');
  const [msg, setMsg] = useState('');
  const [err, setErr] = useState('');
  const [net, setNet] = useState(null);
  const [egress, setEgress] = useState(null);
  const [diag, setDiag] = useState(null);
  const [forkCount, setForkCount] = useState(3);
  const [plan, setPlan] = useState(null);
  const [events, setEvents] = useState(null);
  const [life, setLife] = useState({ action: 'Pause', idleMin: '', maxHours: '' });
  const [fqdns, setFqdns] = useState('');
  const [netPolicy, setNetPolicy] = useState(null);
  const [placement, setPlacement] = useState('');
  const [shot, setShot] = useState(null);
  const [typed, setTyped] = useState('');
  const admin = useIsAdmin();
  const adminOnly = admin ? undefined : 'Administrator only';

  const run = async (label, fn) => {
    setBusy(label);
    setErr('');
    setMsg('');
    try {
      await fn();
    } catch (e) {
      setErr(e.status === 501 ? 'Needs the Kairon backend.' : e.message || String(e));
    } finally {
      setBusy('');
    }
  };

  useEffect(() => {
    setNet(null);
    setEgress(null);
    setDiag(null);
    setErr('');
    setMsg('');
  }, [ns, name]);

  // Poll a running diagnostics job until it finishes.
  useEffect(() => {
    const token = diag?.token || diag?.id;
    if (!token || ['complete', 'completed', 'failed', 'ready', 'done'].includes(String(diag.state || diag.status).toLowerCase())) return undefined;
    const t = setTimeout(() => {
      api.getDiagnostics(ns, name, token).then(setDiag).catch(() => {});
    }, 3000);
    return () => clearTimeout(t);
  }, [diag, ns, name]);

  const diagToken = diag?.token || diag?.id;

  const banner = (
    <>
      {err && <div className="ops-err">{err}</div>}
      <ErrorHelp message={err} ns={row.ns} name={row.name} />
      {msg && <small className="ops-hint">{msg}</small>}
      {!running && <small className="ops-hint">Start the machine to use these tools.</small>}
      {lost && <small className="ops-hint">{cycleFirst(name)} Guest files, snapshots and the display are off.</small>}
    </>
  );
  const parts = {
    banner,
    power: <>
      <div className="ops-row">
        <span>
          Automatic power-off<small>do something when idle, or when the machine reaches a maximum age</small>
        </span>
        <span className="ops-acts">
          <select className="input" value={life.action} onChange={(e) => setLife({ ...life, action: e.target.value })}>
            {['Pause', 'Hibernate', 'Halt', 'Stop', 'Delete'].map((a) => (
              <option key={a}>{a}</option>
            ))}
          </select>
          <input className="input" type="number" min="1" placeholder="idle min" value={life.idleMin} onChange={(e) => setLife({ ...life, idleMin: e.target.value })} />
          <input className="input" type="number" min="1" placeholder="max hours" value={life.maxHours} onChange={(e) => setLife({ ...life, maxHours: e.target.value })} />
          <button
            className="btn sm secondary"
            disabled={!!busy || (!life.idleMin && !life.maxHours)}
            onClick={async () => {
              const warning = lifecycleWarning(life, name);
              if (warning && !(await askConfirm({ ...warning, danger: true }))) return;
              run('life', async () => {
                const body = { wakeOnConnect: true };
                if (life.idleMin) {
                  body.idleTimeoutSeconds = Math.max(60, Number(life.idleMin) * 60);
                  body.idleAction = life.action;
                }
                if (life.maxHours) body.maxLifetimeSeconds = Math.max(60, Number(life.maxHours) * 3600);
                await api.putLifecycle(ns, name, body);
                setMsg('Lifecycle saved.');
              });
            }}
          >
            Save
          </button>
          <button className="btn sm secondary" disabled={!!busy} onClick={() => run('life-clear', async () => { await api.putLifecycle(ns, name, {}); setMsg('Lifecycle cleared.'); })}>
            Clear
          </button>
        </span>
      </div>

    </>,
    guest: <>
      <div className="ops-row">
        <span>Guest file</span>
        <span className="ops-acts">
          <input className="input" value={path} onChange={(e) => setPath(e.target.value)} placeholder="/path/in/guest" />
          <label className="btn sm secondary" style={{ opacity: reachable && !busy ? 1 : 0.5 }}>
            <Upload size={12} /> Upload
            <input
              type="file"
              hidden
              disabled={!reachable || !!busy}
              onChange={(e) => {
                const f = e.target.files?.[0];
                e.target.value = '';
                if (!f) return;
                const dest = path.endsWith('/') ? path + f.name : path;
                run('upload', async () => {
                  await api.putGuestFile(ns, name, dest, new Uint8Array(await f.arrayBuffer()));
                  setMsg(`Uploaded ${f.name} to ${dest}`);
                });
              }}
            />
          </label>
          <button
            className="btn sm secondary"
            disabled={!reachable || !!busy || !path || path.endsWith('/')}
            onClick={() =>
              run('download', async () => {
                const r = await api.getGuestFile(ns, name, path);
                const bin = atob(r.content_base64 || '');
                const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
                const url = URL.createObjectURL(new Blob([bytes]));
                const a = document.createElement('a');
                a.href = url;
                a.download = path.split('/').pop() || 'file';
                a.click();
                setTimeout(() => URL.revokeObjectURL(url), 10000);
              })
            }
          >
            <Download size={12} /> Download
          </button>
        </span>
      </div>

      <div className="ops-row">
        <span>
          Consistent snapshot<small>a disk snapshot taken after Kairon pauses writes inside the guest</small>
        </span>
        <button
          className="btn sm secondary"
          disabled={!reachable || !!busy}
          onClick={() =>
            run('quiesce', async () => {
              const r = await api.quiescedSnapshot(ns, name);
              setMsg(quiescedMessage(r));
            })
          }
        >
          <Snowflake size={12} /> {busy === 'quiesce' ? 'Working…' : 'Request snapshot'}
        </button>
      </div>

      <div className="ops-row">
        <span>
          Screen<small>display of a Mac VM; click the image to click in the guest</small>
        </span>
        <span className="ops-acts">
          <button
            className="btn sm secondary"
            title={adminOnly} disabled={!admin || !reachable || !!busy}
            onClick={() =>
              run('shot', async () => {
                const next = await api.vmScreenshot(ns, name);
                setShot((prev) => {
                  if (prev?.url) URL.revokeObjectURL(prev.url);
                  return next;
                });
              })
            }
          >
            Capture
          </button>
          <input className="input" value={typed} placeholder="text to type" onChange={(e) => setTyped(e.target.value)} />
          <button
            className="btn sm secondary"
            title={adminOnly} disabled={!admin || !reachable || !!busy || !typed}
            onClick={() => run('type', async () => { await api.vmInput(ns, name, { action: 'type', text: typed }); setTyped(''); })}
          >
            Type
          </button>
        </span>
      </div>
      {shot && (
        <div className="dim">
          {shot.blank && <div>The screen is blank.</div>}
          <img
            src={shot.url}
            alt="Guest display"
            style={{ maxWidth: '100%', cursor: 'crosshair' }}
            onClick={(e) => {
              const r = e.currentTarget.getBoundingClientRect();
              const x = Math.round(((e.clientX - r.left) / r.width) * shot.width);
              const y = Math.round(((e.clientY - r.top) / r.height) * shot.height);
              run('click', async () => {
                await api.vmInput(ns, name, { action: 'click', x, y, screen_width: shot.width });
              });
            }}
          />
        </div>
      )}

    </>,
    advanced: <>
      <div className="ops-row">
        <span>
          Diagnostics bundle<small>{diag ? String(diag.state || diag.status || 'started') : 'logs, state, optional dump'}</small>
        </span>
        <span className="ops-acts">
          <button
            className="btn sm secondary"
            disabled={!running || !!busy}
            onClick={() => run('diag', async () => setDiag(await api.startDiagnostics(ns, name)))}
          >
            Collect
          </button>
          {diagToken && (
            <button
              className="btn sm secondary"
              onClick={() =>
                run('diag-dl', () =>
                  api.downloadFile(`/api/v1/vms/${encodeURIComponent(ns)}/${encodeURIComponent(name)}/diagnostics/${encodeURIComponent(diagToken)}/bundle`, `${name}-diagnostics.tar.gz`),
                )
              }
            >
              <Download size={12} /> Bundle
            </button>
          )}
        </span>
      </div>

      <div className="ops-row">
        <span>
          Test outbound access<small>would this machine be able to reach an address?</small>
        </span>
        <span className="ops-acts">
          <input className="input" value={host} onChange={(e) => setHost(e.target.value)} placeholder="api.example.com" />
          <button
            className="btn sm secondary"
            disabled={!running || !!busy || !host.trim()}
            onClick={() => run('egress', async () => setEgress(await api.egressCheck(ns, name, host.trim())))}
          >
            Check
          </button>
        </span>
      </div>
      {egress && <pre className="mono dim">{JSON.stringify(egress, null, 2)}</pre>}

      <div className="ops-row">
        <span>Network activity<small>live traffic counters, connections and dropped packets</small></span>
        <span className="ops-acts">
          {[
            ['stats', 'Stats'],
            ['flows', 'Flows'],
            ['drops', 'Drops'],
          ].map(([k, label]) => (
            <button key={k} className="btn sm secondary" disabled={!running || !!busy} onClick={() => run(k, async () => setNet({ k, v: await api.vmNetwork(ns, name, k) }))}>
              {label}
            </button>
          ))}
        </span>
      </div>
      {net && <pre className="mono dim">{JSON.stringify(net.v, null, 2).slice(0, 4000)}</pre>}

      <div className="ops-row">
        <span>
          Preview a live copy<small>check whether a running copy (a fork) would be accepted, and what it would use. Number of copies:</small>
        </span>
        <span className="ops-acts">
          <input
            className="input"
            type="number"
            min="1"
            max="32"
            value={forkCount}
            onChange={(e) => setForkCount(Math.max(1, Math.min(32, Number(e.target.value) || 1)))}
          />
          <button
            className="btn sm secondary"
            disabled={!running || !!busy}
            onClick={() => run('plan', async () => setPlan(await api.forkPlan(ns, name, { count: forkCount })))}
          >
            Preview
          </button>
        </span>
      </div>
      {plan && (
        <div className="dim">
          {plan.ok ? 'A fork of this size would be accepted.' : 'A fork would be refused:'}
          {(plan.refusals || []).map((r, i) => (
            <div key={i}>• {typeof r === 'string' ? r : r.message || JSON.stringify(r)}</div>
          ))}
          {plan.predicted && <pre className="mono dim">{JSON.stringify(plan.predicted, null, 2).slice(0, 2000)}</pre>}
        </div>
      )}

      <details className="ops-adv">
        <summary>Placement rules (JSON)</summary>
      <div className="ops-row">
        <span>
          Where it may run<small>limit which nodes can run this machine; rules are written as JSON</small>
        </span>
        <span className="ops-acts">
          <button
            className="btn sm secondary"
            disabled={!!busy}
            onClick={() => run('pl-get', async () => setPlacement(JSON.stringify((await api.getPlacement(ns, name))?.placement || {}, null, 2)))}
          >
            Load
          </button>
          <button
            className="btn sm secondary"
            disabled={!!busy || !placement.trim()}
            onClick={() =>
              run('pl-put', async () => {
                const r = await api.putPlacement(ns, name, JSON.parse(placement));
                setPlacement(JSON.stringify(r?.placement || {}, null, 2));
                setMsg('Placement saved. It applies the next time the VM is scheduled or migrated.');
              })
            }
          >
            Save
          </button>
        </span>
      </div>
      {placement && <textarea className="input mono" rows={6} value={placement} onChange={(e) => setPlacement(e.target.value)} />}

      </details>
      <div className="ops-row">
        <span>
          Outbound allow-list<small>{netPolicy ? 'only these addresses can be reached (everything else is blocked)' : 'only the addresses you list, one per line, can be reached'}</small>
        </span>
        <span className="ops-acts">
          <button className="btn sm secondary" disabled={!!busy} onClick={() => run('np-get', async () => {
            try {
              const r = await api.getNetworkPolicy(ns, name);
              setNetPolicy(r?.policy || {});
              setFqdns((r?.policy?.allowFqdns || []).join('\n'));
            } catch {
              setNetPolicy(null);
              setMsg('No network policy on this VM.');
            }
          })}>
            Load
          </button>
        </span>
      </div>
      <textarea
        className="input mono"
        rows={3}
        placeholder="api.example.com&#10;registry.npmjs.org"
        value={fqdns}
        onChange={(e) => setFqdns(e.target.value)}
      />
      <div className="ops-acts">
        <button
          className="btn sm secondary"
          title={adminOnly} disabled={!admin || !!busy || !fqdns.trim()}
          onClick={() =>
            run('np-put', async () => {
              const allowFqdns = fqdns.split('\n').map((l) => l.trim()).filter(Boolean);
              const r = await api.putNetworkPolicy(ns, name, { defaultAllow: false, allowFqdns });
              setNetPolicy(r?.policy || {});
              setMsg(`Allow-list applied (${allowFqdns.length} address${allowFqdns.length === 1 ? '' : 'es'}).`);
            })
          }
        >
          Apply allow-list
        </button>
      </div>

      <div className="ops-row">
        <span>
          Event log<small>what happened to this machine, newest last</small>
        </span>
        <button className="btn sm secondary" disabled={!!busy} onClick={() => run('events', async () => setEvents(await api.vmRuntimeEvents(ns, name)))}>
          Load
        </button>
      </div>
      {events && (
        <pre className="mono dim">
          {(events.items || []).slice(-30).map((e) => `${e.ts || ''}  ${e.event || e.name || ''}`).join('\n') || 'No events.'}
        </pre>
      )}
    </>,
    danger: <>
      <div className="ops-row">
        <span>
          Remove outbound allow-list<small>the machine can reach any address again. Load the allow-list under Advanced first.</small>
        </span>
        <button className="btn sm secondary danger-btn" title={adminOnly || (!netPolicy ? 'Load the allow-list under Advanced first' : undefined)} disabled={!admin || !!busy || !netPolicy} onClick={() => confirmDestroy(
          { title: 'Remove network policy?', message: `Remove the network policy of ${name}? Its egress is no longer limited to the allow-list.`, confirmLabel: 'Remove' },
          (d) => run('np-del', async () => { await d.deleteNetworkPolicy(ns, name); setNetPolicy(null); setFqdns(''); setMsg('Network policy removed.'); }),
        )}>
          Remove
        </button>
      </div>
    </>,
  };
  if (children) return children(parts);
  return (
    <div className="ops-block">
      <h4>
        <Network size={13} /> Runtime tools
      </h4>
      {parts.banner}
      {parts.power}
      {parts.guest}
      {parts.advanced}
      {parts.danger}
    </div>
  );
}
