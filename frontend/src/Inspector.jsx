import { forkDisabledReason } from './forkGate.js';
import { startingNote } from './startingNote.js';
import { useEffect, useRef, useState, useContext } from 'react';
import {
  Play, Square, Pause, ArrowLeftRight, Terminal, Camera, Trash2, RefreshCw,
  Activity, Copy, HardDrive, Ban, CheckCircle, Network, Monitor, Zap, Unlink, Sparkles, Disc, ChevronRight, Plus, Minus, Undo2} from 'lucide-react';
import { Status, Spark } from './status.jsx';
import { api, relTime } from './api.js';
import { canAct, canMutate, normRole, VmRowsContext, SavingContext } from './roles.js';
import { VmGuest, VmDisks, VmRelay } from './VmExtras.jsx';
import { VmNetworkAccess } from './NetworkAccess.jsx';
import { QuotaEditor, LimitRangeEditor } from './QuotaEditor.jsx';
import { VmResize } from './VmResize.jsx';
import { OpsGroup } from './OpsGroup.jsx';
import { VmProtection } from './Protection.jsx';
import { VmYaml } from './VmYaml.jsx';
import { VmLogs } from './VmLogs.jsx';
import { ForwardAccess, forwardPort } from './ForwardAccess.jsx';
import {
  gatewayActive, gatewayAvailable, gatewayExposeBody, gatewayLabel, gatewayProblem,
} from './gatewayAccess.js';
import { POWER_ACTIONS, consoleBlock, vmActions } from './vmActions.js';
import { watchDismiss } from './dismiss.js';
import { VM_TABS, vmHash } from './routes.js';
import { canRestore } from './snapshotCaps.js';
import { backupActionBlock } from './backups.js';
import { confirmDestroy } from './destructive.js';
import { askConfirm } from './Dialogs.jsx';
import { controlBlock, cycleFirst, lostControl } from './attention.js';
import { savingBlock } from './inFlight.js';
import { visibleContainerActs, visibleWorkloadActs } from './workloadActions.js';
import { ErrorHelp, RemedyPanel } from './RemedyPanel.jsx';
import { ForksList } from './ApiOnlyPanels.jsx';
import { WhyStuck } from './WhyStuck.jsx';

/** Tab strip. It wraps rather than scrolling sideways, so no tab is ever hidden. */
export function ITabs({ names, tab, onPick }) {
  return (
    <div className="itabs" role="tablist">
      {names.map((t) => (
        <button key={t} role="tab" aria-selected={tab === t} onClick={() => onPick(t)}>
          {t}
        </button>
      ))}
    </div>
  );
}

export const ACT = {
  start: ['Start', Play],
  stop: ['Stop', Square],
  restart: ['Restart', RefreshCw],
  migrate: ['Migrate', ArrowLeftRight],
  console: ['Console', Terminal],
  snapshot: ['Snapshot', Camera],
  delete: ['Delete', Trash2],
  cordon: ['Cordon', Ban],
  uncordon: ['Uncordon', CheckCircle],
  reboot: ['Reboot', RefreshCw],
  logs: ['Logs', Activity],
  clone: ['Clone', Copy],
  duplicate: ['Duplicate in form', Copy],
  fork: ['Fork live', Copy],
  resize: ['Resize', HardDrive],
  restore: ['Restore', RefreshCw],
  run: ['Run now', Play],
  pause: ['Pause', Pause],
  unpause: ['Unpause', Play],
  publish: ['Publish', HardDrive],
  capture: ['Capture image', Camera],
  eject: ['Eject media', Disc],
  resolve: ['Resolve', CheckCircle],
  ack: ['Acknowledge', CheckCircle],
  reclaim: ['Reclaim…', Unlink],
  undo: ['Undo last change', Undo2],
  scaleup: ['Scale +1', Plus],
  scaledown: ['Scale −1', Minus],
};

const gib = (bytes) => `${(bytes / 1024 ** 3).toFixed(1)} GiB`;

/** The configured size, plus what the host holds for the VM (nothing is held once it is stopped). The host figure includes hypervisor overhead and page
 *  cache and can exceed the size, so it is never shown as a percentage of it: nothing reports guest usage. */
export function MemoryCard({ ram, metrics, loading, stopped = false }) {
  const host = Number(metrics?.host_memory_bytes) || 0;
  return (
    <div title="Memory the host holds for this machine, including hypervisor overhead and page cache. It is not what the guest is using, which is not reported.">
      <small>Memory</small>
      <b>{ram ?? '—'} GiB</b>
      <small className="spark-note">{stopped ? 'Not running' : host ? `${gib(host)} held on host` : loading ? '…' : 'No host reading'}</small>
      {!stopped && <small className="spark-note">Guest usage not reported</small>}
    </div>
  );
}

const series = (arr, now) => {
  const a = arr.length ? arr : [Number(now) || 0];
  return a.length === 1 ? [a[0], a[0]] : a;
};

function resolveActs(res, row) {
  let acts = (res.acts || []).slice();
  if (!row.cdroms?.length) acts = acts.filter((a) => a !== 'eject');
  const prefer = ['console', 'logs', 'start', 'stop', 'pause', 'unpause', 'cordon', 'uncordon'];
  const byPrefer = (a, b) => {
    const ia = prefer.indexOf(a);
    const ib = prefer.indexOf(b);
    if (ia === -1 && ib === -1) return 0;
    if (ia === -1) return 1;
    if (ib === -1) return -1;
    return ia - ib;
  };
  acts.sort(byPrefer);
  if (res.kind === 'Workload') acts = visibleWorkloadActs(acts, row);
  if (res.kind === 'Container') acts = visibleContainerActs(acts, row);
  if (res.kind === 'VirtualMachine') {
    const va = vmActions(row.baseStatus || row.status, { deleting: row.deleting });
    return acts.filter((a) => !POWER_ACTIONS.includes(a) || va[a]?.visible);
  }
  acts = acts.map((a) => {
    if (a === 'cordon' && row.status === 'Cordoned') return 'uncordon';
    if (a === 'uncordon' && row.status !== 'Cordoned') return 'cordon';
    return a;
  });
  return acts.filter((a, i, s) => s.indexOf(a) === i);
}

/** The RDP routes answer 200 when the script in the guest failed; the body says so. */
export function guestResult(resp) {
  const r = resp?.data ?? resp;
  if (r?.success === false) throw new Error(r.message || 'The command failed inside the guest');
  return r;
}

function VmOps({ row, onDone }) {
  const ns = row.ns || 'default';
  const name = row.name;
  const [expose, setExpose] = useState(null);
  const [rdp, setRdp] = useState(null);
  const [guest, setGuest] = useState(null);
  // These run a command inside the guest, so a machine that is not running can only refuse them.
  const lost = lostControl(row);
  const off = row.status !== 'Running' || lost;
  const offWhy = lost ? cycleFirst(name) : off ? 'The machine is not running' : undefined;
  const [sockets, setSockets] = useState(String(parseInt(String(row.cpu), 10) || 2));
  const [memory, setMemory] = useState(`${Number(row.ram) || 2}Gi`);
  const [busy, setBusy] = useState('');
  const [err, setErr] = useState('');

  const refresh = async () => {
    const unread = (e) => ({ unread: e?.message || String(e) });
    const [ex, rd, gs] = await Promise.all([
      api.getExpose(ns, name).catch(unread),
      api.getRdpExpose(ns, name).catch(unread),
      api.getGuestStatus(ns, name).catch(() => null),
    ]);
    setExpose(ex);
    setRdp(rd);
    setGuest(gs);
  };

  useEffect(() => {
    let cancelled = false;
    setErr('');
    (async () => {
      try {
        await refresh();
      } catch (e) {
        if (!cancelled) setErr(e.message || String(e));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [row.id]);

  const run = async (label, fn) => {
    setBusy(label);
    setErr('');
    try {
      await fn();
      await refresh();
      onDone?.(label);
    } catch (e) {
      setErr(e.message || String(e));
    } finally {
      setBusy('');
    }
  };

  const remove = async (label, title, message, call, confirmLabel = 'Turn off') => {
    setErr('');
    try {
      const ok = await confirmDestroy({ title, message, confirmLabel }, async (d) => {
        setBusy(label);
        await call(d);
      });
      if (!ok) return;
      await refresh();
      onDone?.(label);
    } catch (e) {
      setErr(e.message || String(e));
    } finally {
      setBusy('');
    }
  };

  const sshOn = !!(expose?.enabled || expose?.service);
  const rdpOn = !!(rdp?.enabled || rdp?.service);
  const sshFwd = forwardPort(expose) !== null;
  const rdpFwd = forwardPort(rdp) !== null;

  return (
    <div className="ops">
      {err && <div className="ops-err">{err}</div>}
      <ErrorHelp message={err} ns={ns} name={name} />
      <VmRelay row={row}>
        {(r) => (
          <>
            {r.banner}
            <OpsGroup id="power">
              <div className="ops-block">{r.power}</div>
            </OpsGroup>
            <OpsGroup id="resize">
              <VmResize row={row} onDone={onDone} />
      <div className="ops-block">
        <h4>
          <Zap size={13} /> Change size without a restart
        </h4>
        <small className="ops-hint">Set vCPU sockets and memory on the running machine. Use Resize above if it may restart.</small>
        <div className="ops-fields">
          <label>
            Sockets
            <input value={sockets} onChange={(e) => setSockets(e.target.value)} />
          </label>
          <label>
            Memory
            <input value={memory} onChange={(e) => setMemory(e.target.value)} placeholder="4Gi" />
          </label>
        </div>
        <button
          className="btn sm primary"
          disabled={!!busy || lost}
          title={lost ? cycleFirst(name) : undefined}
          onClick={async () => {
            const s = parseInt(sockets, 10);
            if (!(await askConfirm({ title: `Hot-plug ${name}?`, message: `Change the running machine ${name} to ${s || '?'} sockets and ${memory} of memory?`, confirmLabel: 'Hot-plug' }))) return;
            run('Hotplug', () =>
              api.hotplugVm(ns, name, {
                sockets: Number.isFinite(s) ? s : undefined,
                memory: memory || undefined,
              }),
            );
          }}
        >
          {busy === 'Hotplug' ? 'Applying…' : 'Apply live'}
        </button>
        {lost && <small className="ops-hint">{cycleFirst(name)}</small>}
      </div>

            </OpsGroup>
            <OpsGroup id="access">
              <div className="ops-block">
      <div className="ops-block">
        <div className="ops-row">
          <span>
            SSH
            <small title={gatewayProblem(expose)}>
              {expose?.unread ? 'could not be read' : sshOn ? (gatewayActive(expose) ? gatewayLabel(expose) : expose?.service_type || expose?.type || 'on') : 'off'}
            </small>
          </span>
          {sshFwd ? (
            <ForwardAccess info={expose} ssh />
          ) : (
          <button
            className="btn sm secondary"
            disabled={!!busy || !!expose?.unread}
            title={expose?.unread}
            onClick={() =>
              sshOn
                ? remove('SSH off', `Disable SSH for ${name}?`, 'The SSH service is removed and open sessions through it drop.', (d) => d.deleteExpose(ns, name))
                : run('SSH on', () =>
                    api.putExpose(ns, name, {
                      enabled: true,
                      service_type: 'ClusterIP',
                      ports: [{ port: 22, target_port: 22 }],
                    }),
                  )
            }
          >
            {busy === 'SSH on' || busy === 'SSH off' ? '…' : sshOn ? 'Disable' : 'Enable'}
          </button>
          )}
          {!sshFwd && !sshOn && (gatewayAvailable(expose) ? (
            <button
              className="btn sm secondary"
              disabled={!!busy}
              title={`Publish through gateway ${expose.gateway.parent || ''}`}
              onClick={() => run('SSH gateway', () => api.putExpose(ns, name, gatewayExposeBody('ssh')))}
            >
              {busy === 'SSH gateway' ? '…' : 'Via gateway'}
            </button>
          ) : null          )}
        </div>
        <div className="ops-row">
          <span>
            Remote Desktop (RDP)
            <small title={gatewayProblem(rdp)}>
              {rdp?.unread ? 'could not be read' : rdpOn ? (gatewayActive(rdp) ? gatewayLabel(rdp) : rdp?.service_type || 'ClusterIP') : 'off'}
            </small>
          </span>
          {rdpFwd ? (
            <ForwardAccess info={rdp} />
          ) : (
          <button
            className="btn sm secondary"
            disabled={!!busy || !!rdp?.unread}
            title={rdp?.unread}
            onClick={() =>
              rdpOn
                ? remove('RDP off', `Disable RDP for ${name}?`, 'The RDP service is removed and open sessions through it drop.', (d) => d.deleteRdpExpose(ns, name))
                : run('RDP on', () =>
                    api.putRdpExpose(ns, name, {
                      enabled: true,
                      service_type: 'ClusterIP',
                    }),
                  )
            }
          >
            {busy.startsWith('RDP') ? '…' : rdpOn ? 'Disable' : 'Enable'}
          </button>
          )}
          {!rdpFwd && !rdpOn && (gatewayAvailable(rdp) ? (
            <button
              className="btn sm secondary"
              disabled={!!busy}
              title={`Publish through gateway ${rdp.gateway.parent || ''}`}
              onClick={() => run('RDP gateway', () => api.putRdpExpose(ns, name, gatewayExposeBody('rdp')))}
            >
              {busy === 'RDP gateway' ? '…' : 'Via gateway'}
            </button>
          ) : null          )}
        </div>
        <div className="ops-acts" style={{ marginTop: 8 }}>
          <button
            className="btn sm secondary"
            disabled={!!busy || off}
            title={offWhy}
            onClick={() => run('Enable RDP guest', async () => guestResult(await api.enableRdpGuest(ns, name)))}
          >
            Turn on Remote Desktop in the guest
          </button>
        </div>
      </div>

              </div>
            </OpsGroup>
            <OpsGroup id="guest">
              <div className="ops-block">
      <div className="ops-block">
        <small className="ops-hint">
          {guest
            ? guest.connected || guest.guest_agent_connected
              ? 'Guest agent connected'
              : 'Guest agent not connected — these actions need it'
            : 'Guest status unavailable'}
        </small>
        <div className="ops-acts">
          <button
            className="btn sm secondary"
            disabled={!!busy || off}
            title={offWhy}
            onClick={async () => {
              if (!(await askConfirm({ title: `Patch ${name}?`, message: `Takes a snapshot of ${name} first, then upgrades every package inside the guest. Services in it may restart. Nothing is patched if the snapshot fails.`, confirmLabel: 'Patch' }))) return;
              run('Guest patch', () => api.guestPatch(ns, name, { snapshot_first: true }));
            }}
          >
            Update software
          </button>
          <button
            className="btn sm secondary"
            disabled={!!busy || off}
            title={offWhy || 'Runs fstrim so blocks the guest no longer uses go back to storage'}
            onClick={() => run('Reclaim', () => api.disksReclaim(ns, name))}
          >
            Free unused disk space
          </button>
          <button
            className="btn sm secondary"
            disabled={!!busy}
            onClick={() => run('Ceph snap', () => api.atlasVmCephSnapshot(ns, name))}
          >
            Atlas Ceph snapshot
          </button>
        </div>
      </div>

                <div className="ops-block">{r.guest}</div>
              </div>
            </OpsGroup>
            <OpsGroup id="advanced">
              <VmDisks row={row} onDone={onDone} />
              <ForksList ns={ns} name={name} />
              <div className="ops-block">{r.advanced}</div>
            </OpsGroup>
            <OpsGroup id="danger">
              <div className="ops-block">
                <div className="ops-acts">
          <button
            className="btn sm secondary"
            disabled={!!busy || off}
            title={offWhy || 'Ask the guest OS to reboot itself; the machine stays running'}
            onClick={() => remove('Guest reboot', `Reboot the guest OS on ${name}?`, `${name} keeps running; only its operating system restarts, so programs get a normal shutdown. Use Restart instead if the guest does not respond.`, async (d) => guestResult(await d.rebootGuest(ns, name)), 'Reboot')}
          >
            Restart the guest OS
          </button>
          <button
            className="btn sm secondary"
            disabled={!!busy || off}
            title={offWhy}
            onClick={() => remove('Disable RDP guest', `Disable RDP inside ${name}?`, 'Remote Desktop is turned off in the guest and RDP sessions drop.', async (d) => guestResult(await d.disableRdpGuest(ns, name)))}
          >
            Turn off Remote Desktop in the guest
          </button>
                </div>
                {r.danger}
              </div>
            </OpsGroup>
          </>
        )}
      </VmRelay>
    </div>
  );
}

/** Events, security checks and live CPU history of one machine; nothing for other kinds. */
export function useVmLive(res, row, { events: wantEvents = true } = {}) {
  const [events, setEvents] = useState([]);
  const [eventsError, setEventsError] = useState('');
  const [metrics, setMetrics] = useState(null);
  const [security, setSecurity] = useState(null);
  const [loading, setLoading] = useState(false);
  const [hist, setHist] = useState({ cpu: [] });

  useEffect(() => {
    setHist({ cpu: [] });
    setEvents([]);
    setEventsError('');
    setMetrics(null);
    setSecurity(null);
    if (!row || res?.kind !== 'VirtualMachine') return;
    let cancelled = false;
    setLoading(true);
    (async () => {
      try {
        const [ev, met, sec] = await Promise.all([
          wantEvents
            ? api.vmEvents(row.ns || 'default', row.name).catch((e) => {
              if (!cancelled) setEventsError(e?.message || String(e));
              return [];
            })
            : [],
          api.vmMetrics(row.name, row.ns || 'default').catch(() => null),
          api.vmSecurity(row.ns || 'default', row.name).catch(() => null),
        ]);
        if (!cancelled) {
          setEvents(Array.isArray(ev) ? ev.slice(0, 12) : []);
          setMetrics(met);
          if (met) setHist({ cpu: [met.cpu_usage_percent].filter((v) => v != null) });
          setSecurity(sec);
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [row?.id, res?.kind, wantEvents]);

  // Real history: poll live metrics every 10s while a running VM is shown and keep the last 30
  // samples (the sparkline used to be drawn from a single reading, so it was always a flat line).
  const rowKey = row?.id;
  const rowName = row?.name;
  const rowNs = row?.ns || 'default';
  const running = row?.status === 'Running';
  useEffect(() => {
    if (!rowKey || res?.kind !== 'VirtualMachine' || !running) return undefined;
    let stop = false;
    const tick = async () => {
      const m = await api.vmMetrics(rowName, rowNs).catch(() => null);
      if (stop || !m) return;
      setMetrics(m);
      if (m.cpu_usage_percent != null) setHist((h) => ({ cpu: [...h.cpu, m.cpu_usage_percent].slice(-30) }));
    };
    const t = setInterval(tick, 10000);
    return () => {
      stop = true;
      clearInterval(t);
    };
  }, [rowKey, rowName, rowNs, running, res?.kind]);

  return { events, eventsError, metrics, security, loading, hist };
}

/** CPU and memory cards. */
export function Vitals({ row, live }) {
  const cpuPct = live.metrics?.cpu_usage_percent;
  return (
    <div className="spark">
      <div>
        <small>
          <span title="Percent of one core, averaged since the VM started">CPU avg</span> <span>{cpuPct != null ? `${Math.round(cpuPct)}%` : '—'}</span>
        </small>
        <b>{row.cpu ?? '—'} vCPU</b>
        {cpuPct != null ? (
          <Spark data={series(live.hist.cpu, cpuPct)} color="var(--accent)" />
        ) : (
          <small style={{ color: 'var(--ink-3)' }}>{live.loading ? 'Loading metrics…' : 'No live metrics'}</small>
        )}
      </div>
      <MemoryCard ram={row.ram} metrics={live.metrics} loading={live.loading} stopped={['Halted', 'Stopped'].includes(row.status)} />
    </div>
  );
}

function factRows(res, row) {
  return (res.insp || []).filter(([, k]) => k !== 'reason' || row.reason).map(([l, k]) => [l, row[k]]);
}

export function StartingNote({ row }) {
  const note = startingNote(row);
  return note ? <p className="ops-hint starting-note" role="status">{note}</p> : null;
}

export function Facts({ rows }) {
  return (
    <div className="form">
      {rows.map(([l, v], i) => (
        <div className="frow" key={`${l}-${i}`}>
          <label>{l}</label>
          <span className="mono">{String(v ?? '—')}</span>
        </div>
      ))}
    </div>
  );
}

export const vmTabNames = (role) => VM_TABS.filter((t) => canMutate(role) || (t !== 'Logs' && t !== 'YAML' && t !== 'Ops'));

/** The backend prints a missing phase as "None"; say "starting" instead ("phase None → Running"). */
export const friendlyEventMessage = (m) => (m == null ? m : String(m).replace(/\bNone\b(?=\s*(?:→|->))/g, 'starting'));

/** "2026-01-02 03:04:05 UTC (5m ago) · message". */
export function eventText(e) {
  const t = Date.parse(e.timestamp || '');
  const when = Number.isFinite(t) ? `${new Date(t).toISOString().slice(0, 19).replace('T', ' ')} UTC (${relTime(e.timestamp)})` : '';
  return [when, friendlyEventMessage(e.message)].filter(Boolean).join(' · ') || '—';
}

/** The content of one VM tab. */
export function VmTab({ tab, res, row, role, live, onOpsDone }) {
  const done = (l) => onOpsDone?.(l);
  if (tab === 'Ops') return <VmOps row={row} onDone={done} />;
  if (tab === 'Logs') return <VmLogs key={row.id} row={row} />;
  if (tab === 'Guest') return <VmGuest row={row} />;
  if (tab === 'YAML') return <VmYaml row={row} role={role} onDone={done} />;
  if (tab === 'Network') return <VmNetworkAccess row={row} />;
  if (tab === 'Protection') return <VmProtection row={row} canWrite={canMutate(role)} />;
  if (tab === 'Events') {
    const events = live.events.length
      ? live.events.map((e) => [e.reason || e.type_ || e.type || 'Event', eventText(e)])
      : [['Events', live.loading ? 'Loading…' : live.eventsError ? `Could not read events: ${live.eventsError}` : 'No recent events']];
    return <Facts rows={events} />;
  }
  const rows = factRows(res, row);
  if (live.security?.score != null) {
    rows.push(['Configuration score', `${live.security.score} / 100`]);
    for (const c of live.security.checks || []) rows.push([c.name, `${c.pass ? '✓' : '✗'} ${c.detail || ''}`.trim()]);
  }
  return <Facts rows={rows} />;
}

/** One row of buttons: the first `shown` actions, the rest under More. */
export function ActionBar({ res, row, role, onAct, shown }) {
  const [moreOpen, setMoreOpen] = useState(false);
  const moreRef = useRef(null);
  useEffect(() => (moreOpen ? watchDismiss(document, () => moreRef.current, () => setMoreOpen(false)) : undefined), [moreOpen]);
  useEffect(() => setMoreOpen(false), [row.id]);

  const machines = useContext(VmRowsContext);
  const saving = useContext(SavingContext);
  const isVm = res.kind === 'VirtualMachine';
  const acts = resolveActs(res, row).filter((a) => canAct(role, a, res));
  const vmAct = isVm ? vmActions(row.baseStatus || row.status, { deleting: row.deleting, pending: row.powerOp }) : null;
  const actState = (a) => {
    const blocked = controlBlock(res.kind, a, [row], machines) || savingBlock(res.kind, a, [row], saving);
    if (blocked) return { enabled: false, why: blocked };
    const st = vmAct?.[a];
    if (st) return st;
    if (isVm && a === 'console') {
      const why = consoleBlock(row.baseStatus || row.status, { deleting: row.deleting, pending: row.powerOp });
      if (why) return { enabled: false, why };
    }
    if (res.kind === 'Backup' && backupActionBlock(a, row)) return { enabled: false, why: backupActionBlock(a, row) };
    if (res.kind === 'Snapshot' && a === 'restore' && !canRestore(row)) {
      return { enabled: false, why: 'Only a Ready snapshot can be restored' };
    }
    if (isVm && a === 'migrate' && row.powerOp) return { enabled: false, why: `${row.powerOp} wait for it to finish` };
    if (isVm && a === 'delete' && row.deleting) return { enabled: false, why: 'Already being deleted' };
    return { enabled: true, why: '' };
  };
  const button = (a, menu) => {
    const [l0, I] = ACT[a] || [a, Activity];
    const l = a === 'clone' && res.kind === 'Template' ? 'Create VM' : l0;
    const tone = menu
      ? a === 'delete' ? 'danger' : ''
      : `btn ${a === 'console' || a === 'logs' ? 'primary' : a === 'delete' ? 'danger' : ''}`;
    return (
      <button
        key={a}
        className={tone}
        disabled={!actState(a).enabled || (a === 'fork' && !!forkDisabledReason(row))}
        title={actState(a).why || (a === 'fork' ? forkDisabledReason(row) : undefined) || undefined}
        onClick={() => {
          setMoreOpen(false);
          onAct(a);
        }}
      >
        <I size={13} />
        {l}
      </button>
    );
  };
  const more = acts.slice(shown);
  // A greyed-out button says why in words, not only in a tooltip.
  const whyNot = ['Snapshot', 'Backup'].includes(res.kind) && acts.includes('restore') ? actState('restore').why : '';

  return (
    <div className="insp-acts">
      {whyNot && <small className="insp-why">Restore is off: {whyNot.replace(/\.$/, '')}.</small>}
      {acts.slice(0, shown).map((a) => button(a, false))}
      {more.length > 0 && (
        <div className="insp-more" ref={moreRef}>
          <button className="btn" aria-expanded={moreOpen} onClick={() => setMoreOpen((o) => !o)}>
            More
          </button>
          {moreOpen && <div className="insp-more-menu">{more.map((a) => button(a, true))}</div>}
        </div>
      )}
    </div>
  );
}

/** The slide-over panel. For a VM it is a summary; everything else about the VM is on its own page. */
export function Inspector({ res, row, hide, onAct, onOpsDone, onAskAi, role = 'admin', vms, opError, onChanged }) {
  const [tab, setTab] = useState('Info');
  const isVm = res?.kind === 'VirtualMachine';
  const live = useVmLive(res, row, { events: false });
  useEffect(() => setTab('Info'), [row?.id, res?.kind]);

  if (!row) {
    return (
      <aside className={`insp ${hide ? 'hide' : ''}`}>
        <div className="empty">
          <div>
            <b>No selection</b>
            Select an item to inspect it.
          </div>
        </div>
      </aside>
    );
  }

  const isQuota = res.kind === 'Quota';
  const tabNames = isQuota
    ? ['Info', ...(normRole(role) === 'admin' && row.source !== 'MachineQuota' ? ['Quota', 'Limits'] : [])]
    : ['Info'];
  const summary = factRows(res, row);
  if (isVm && live.security?.score != null) {
    // Say what costs the points here too; the checks are otherwise only on the full page.
    const failing = (live.security.checks || []).filter((c) => !c.pass).map((c) => c.name);
    summary.push(['Configuration score', `${live.security.score} / 100${failing.length ? ` · off: ${failing.join(', ')}` : ''}`]);
  }

  return (
    <aside className={`insp ${hide ? 'hide' : ''}`}>
      <div className="insp-scroll">
        <div className="insp-h">
          <h2>{row.name}</h2>
          <div className="kind">
            {isVm ? 'Machine' : res.kind}
            {row.status && (
              <>
                {' · '}
                <Status s={row.status} />
              </>
            )}
          </div>
          {/* In the sticky header, so it is on screen however short the window is. */}
          {isVm && (
            <a className="insp-full" href={vmHash(row.ns || 'default', row.name)} title={`Events,${canMutate(role) ? ' console log,' : ''} guest, network, protection${canMutate(role) ? ', YAML and operations' : ''}`}>
              Open full page <ChevronRight size={14} />
            </a>
          )}
          {res.kind === 'Snapshot' && row.vm && row.vm !== '—' && (
            <a className="insp-full" href={vmHash(row.ns || 'default', row.vm, 'Protection')}>
              {canRestore(row) ? `Protection of ${row.vm}` : `Take a new one from ${row.vm}`} <ChevronRight size={14} />
            </a>
          )}
          {onAskAi && (
            <button type="button" className="btn sm secondary insp-ai" onClick={() => onAskAi(row)}>
              <Sparkles size={12} /> Ask AI
            </button>
          )}
        </div>
        <RemedyPanel kind={res.kind} row={row} vms={vms} onChanged={onChanged} />
        {isVm && <StartingNote row={row} />}
        {(res.kind === 'Pod' || res.kind === 'Workload') && (
          <WhyStuck key={row.id} ns={row.ns} kind={res.kind === 'Pod' ? 'Pod' : row.type} name={row.name} />
        )}
        <ErrorHelp message={opError} ns={row.ns} name={isVm ? row.name : undefined} onChanged={onChanged} />
        {res.spark && <Vitals row={row} live={live} />}
        {isVm ? (
          <Facts rows={summary} />
        ) : (
          <>
            {tabNames.length > 1 && <ITabs names={tabNames} tab={tab} onPick={setTab} />}
            {tab === 'Quota' && isQuota ? (
              <QuotaEditor row={row} onDone={(l) => onOpsDone?.(l)} />
            ) : tab === 'Limits' && isQuota ? (
              <LimitRangeEditor row={row} onDone={(l) => onOpsDone?.(l)} />
            ) : (
              <Facts rows={summary} />
            )}
          </>
        )}
      </div>
      <ActionBar res={res} row={row} role={role} onAct={onAct} shown={isVm ? 3 : 4} />
    </aside>
  );
}
