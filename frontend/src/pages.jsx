import { useState, useEffect, useRef, lazy, Suspense } from 'react';
import { SnapshotCreateNotice } from './SnapshotBanner.jsx';
import { IntentPanel } from './IntentPanel.jsx';
import { ForecastBand } from './ForecastBand.jsx';
import { McpServersBox } from './McpServersBox.jsx';
import { StateBackupBox } from './StateBackupBox.jsx';
import { IdentityBox } from './IdentityBox.jsx';
import { SsoButton } from './SsoButton.jsx';
import { MfaBox } from './MfaBox.jsx';
import { useFocusTrap } from './a11y.js';
import {
  ChevronRight, ArrowRight, Monitor, Terminal, Archive, Plus, X, Copy, RefreshCw,
  Network, Database, Shield, Settings, Loader2, CheckCircle, Activity, Cpu,
} from 'lucide-react';
import { Status } from './status.jsx';
import { api, loginErrorMessage } from './api.js';
import { PremiumLoginShell, LoginError } from './PremiumLoginShell.jsx';
import { HOT_PCT, hotHosts, overviewProblems, pctTitle } from './overview.js';
import { ProblemList } from './ProblemList.jsx';
import { parseSshKeys as parseKeys, preferredTemplate, sshKeyError } from './access.js';
import { SavedKeys } from './SavedKeys.jsx';
import { mergeKeys } from './savedKeys.js';
import { templateLoginUser } from './connect.js';
import { canGenerateSshKey, generateSshKeyPair, keyFileName, sshConfigBlock } from './sshKeygen.js';
import { diskChoice } from './diskChoice.js';
import { CopyCommand } from './CopyCommand.jsx';
import { hostRoom, sizeFit } from './capacity.js';
import { buildPreflightBody, preflightKey, summarizePreflight } from './createPreflight.js';
import { loginChoice } from './loginChoice.js';
import { CloudConfig } from './CloudConfig.jsx';
import { PasswordHelp } from './PasswordHelp.jsx';
import { LogsPanel } from './LogsPanel.jsx';

const VncConsole = lazy(() => import('./VncConsole.jsx').then((m) => ({ default: m.VncConsole })));
import { PageHero } from './PageHero.jsx';
import { FleetHero } from './FleetHero.jsx';
import { groupSeries, sizeLabel, sizeNote, summaryName } from './instanceTypes.js';
import { Reveal, useSeries, PulseFigure, OsBadge, osInfo, EmptyArt } from './story.jsx';
import { askConfirm, notice } from './Dialogs.jsx';
import { machineNameError, suggestMachineName } from './machineName.js';
import { NameReroll, useSuggestedName } from './NameReroll.jsx';
import { useCanMutate } from './roles.js';

function listJoin(items) {
  const xs = [...new Set(items.filter(Boolean))];
  return xs.length < 2 ? xs.join('') : `${xs.slice(0, -1).join(', ')} and ${xs[xs.length - 1]}`;
}

export function Mission({ data, go, onCreate, onConsole, healthOk, podSummary, loaded = true, loadError, role, onFix }) {
  const vms = data.vms?.rows || [];
  const hosts = data.hosts?.rows || [];
  const run = vms.filter((v) => v.status === 'Running').length;
  const problems = overviewProblems(data, podSummary);
  const hot = hotHosts(hosts);
  const measured = hosts.filter((h) => h.cpu != null);
  const cpuAvg = measured.length ? Math.round(measured.reduce((a, h) => a + h.cpu, 0) / measured.length) : null;
  const memGiB = vms.filter((v) => v.status === 'Running').reduce((a, v) => a + (Number(v.ram) || 0), 0);
  const alertCount = (data.alerts?.rows || []).filter((a) => !/resolved/i.test(a.status || '')).length + problems.filter((p) => p.page !== 'alerts' && p.page !== 'pods').length;
  const series = useSeries({ run: loaded ? run : null, cpu: cpuAvg, mem: loaded ? memGiB : null, alerts: loaded ? alertCount : null });

  const needs = problems.length;
  // Until machines and hosts have loaded once, nothing is known about the cluster.
  const unknown = !loaded;
  const headline = !healthOk
    ? 'Can’t reach the cluster reliably.'
    : unknown
      ? loadError ? 'Can’t read the cluster.' : 'Checking your cluster…'
    : hot.length
      ? `${hot.length === 1 ? 'A node is' : `${hot.length} nodes are`} under pressure.`
      : needs
        ? `${needs} thing${needs === 1 ? '' : 's'} need${needs === 1 ? 's' : ''} a look.`
        : !vms.length
          ? 'Your private cloud is ready.'
          : run === vms.length
            ? 'Everything’s running.'
            : 'Everything’s healthy.';
  const templates = (data.templates?.rows || []).filter((t) => !/^(ubuntu|debian|fedora|centos|almalinux|rocky|opensuse|windows)$/.test(t.name));
  const seenFamily = new Set();
  const featured = templates
    .filter((t) => {
      const fam = osInfo(t.name).family;
      if (seenFamily.has(fam)) return false;
      seenFamily.add(fam);
      return true;
    })
    .slice(0, 12);

  const shortcuts = [
    { I: Monitor, t: 'Create a machine', p: 'Pick an OS, size it, boot it.', tone: 'sky', run: () => { go('vms'); onCreate?.(); } },
    { I: Terminal, t: 'Open a console', p: 'A live screen in your browser.', tone: 'violet', run: () => go('console') },
    { I: Archive, t: 'Protect a machine', p: 'Snapshots, backups and DR.', tone: 'emerald', run: () => go('snapshots') },
    { I: Activity, t: 'Check capacity', p: 'Headroom before you scale.', tone: 'amber', run: () => go('monitoring') },
  ];

  return (
    <div className="mission story">
      <section className="story-hero compact">
        <div className="story-hero-copy">
          <p className="story-eyebrow">Private cloud command center</p>
          <h1>{headline}</h1>
          <p className="story-lede">
            {unknown ? (
              loadError || 'Fetching machines and nodes.'
            ) : (
              <>
                {run} of {vms.length} machine{vms.length === 1 ? '' : 's'} running on {hosts.length} node
                {hosts.length === 1 ? '' : 's'}.{' '}
                {!healthOk ? 'The API is degraded; figures may be stale.' : loadError ? `Last refresh failed: ${loadError}` : 'Live from your cluster.'}
              </>
            )}
          </p>
        </div>
        {!unknown && (
          <ProblemList
            problems={problems}
            clear={healthOk && !loadError}
            role={role}
            onOpen={(p) => go(p.page, p.id)}
            onFix={onFix}
          />
        )}
        <div className="story-cta">
          <button className="pill" onClick={() => { go('vms'); onCreate?.(); }}>
            <Plus size={16} />
            Create a machine
          </button>
          <button className="link on-dark" onClick={() => go('console')}>
            Open a console
            <ChevronRight size={16} />
          </button>
        </div>
      </section>

      <section className="pulse-band">
        <Reveal className="pulse-grid">
          <PulseFigure label="Machines running" value={loaded ? run : '—'} unit={loaded ? `/${vms.length}` : ''} series={series.run} tone="sky" />
          <PulseFigure
            label="Node CPU"
            value={cpuAvg ?? '—'}
            unit={cpuAvg == null ? '' : '%'}
            series={series.cpu}
            tone={cpuAvg != null && cpuAvg >= HOT_PCT ? 'amber' : 'violet'}
            sub={cpuAvg == null ? 'No metrics-server data' : `${hosts.length} node${hosts.length === 1 ? '' : 's'}`}
          />
          <PulseFigure label="VM memory" value={loaded ? memGiB : '—'} unit={loaded ? ' GiB' : ''} series={series.mem} tone="emerald" sub="Allocated to running machines" />
          <PulseFigure label="Alerts" value={loaded ? alertCount : '—'} series={series.alerts} tone={!loaded || alertCount ? 'amber' : 'emerald'} />
        </Reveal>
      </section>

      <section className="story-hero fleet-band">
        <Reveal className="story-hero-art">
          <FleetHero
            hosts={hosts}
            vms={vms}
            onVm={(v) => (v.status === 'Running' && onConsole ? onConsole(v) : go('vms', v.id))}
            onHost={(h) => go('hosts', h.id)}
          />
        </Reveal>
      </section>

      <div className="story-duo">
        {hosts.length > 0 && (
          <section className="story-band">
            <Reveal className="apple-chapter">
              <div className="kicker">Capacity</div>
              <h2>Headroom, per node.</h2>
              <p>CPU and memory pressure across the nodes running your machines.</p>
              <div className="cap-list">
                {hosts.slice(0, 8).map((h) => (
                  <button key={h.id} className="cap-row" onClick={() => go('hosts', h.id)}>
                    <span className="cap-name">
                      <b>{h.name}</b>
                      <Status s={h.status} />
                    </span>
                    <span className="cap-bar" title={pctTitle('CPU', h.cpu)}>
                      <i style={{ width: `${Math.min(100, Number(h.cpu) || 0)}%` }} data-hot={Number(h.cpu) > 85 || undefined} />
                    </span>
                    <span className="cap-bar mem" title={pctTitle('Memory', h.mem)}>
                      <i style={{ width: `${Math.min(100, Number(h.mem) || 0)}%` }} data-hot={Number(h.mem) > 85 || undefined} />
                    </span>
                    <span className="cap-num">
                      {h.cpu == null ? '—' : `${h.cpu}%`} · {h.mem == null ? '—' : `${h.mem}%`}
                    </span>
                  </button>
                ))}
              </div>
            </Reveal>
          </section>
        )}

      </div>

      <ForecastBand go={go} />

      <section className="story-band paper">
        <Reveal className="apple-chapter">
          <div className="kicker">Shortcuts</div>
          <h2>Do something great.</h2>
          <p>The things people come here to do, one click away.</p>
          <div className="tile-shelf">
            {shortcuts.map((s, i) => (
              <Reveal key={s.t} as="button" className="tile" data-tone={s.tone} delay={i * 70} onClick={s.run}>
                <span className="tile-ico">
                  <s.I size={22} />
                </span>
                <b>{s.t}</b>
                <p>{s.p}</p>
                <span className="tile-go">
                  Go <ChevronRight size={14} />
                </span>
              </Reveal>
            ))}
          </div>
        </Reveal>
      </section>

      {featured.length > 0 && (
        <section className="story-band">
          <Reveal className="apple-chapter">
            <div className="kicker">Templates</div>
            <h2>Current releases, ready to boot.</h2>
            <p>{listJoin(featured.map((t) => { const o = osInfo(t.name); return `${o.label} ${o.version || ''}`.trim(); }))}, with cloud-init and the guest agent built in.</p>
            <div className="os-shelf">
              {featured.map((t) => {
                const o = osInfo(t.name);
                return (
                  <button key={t.id} className="os-card" onClick={() => { go('vms'); onCreate?.(t.name); }}>
                    <OsBadge name={t.name} size={44} />
                    <b>{o.label}</b>
                    <small>{o.version}</small>
                  </button>
                );
              })}
            </div>
            <button className="link" onClick={() => go('templates')}>
              All templates
              <ChevronRight size={16} />
            </button>
          </Reveal>
        </section>
      )}

      <footer className="story-foot">
        <span>Veyron · Zyvor AI Labs</span>
        <span>
          Press <kbd>⌘K</kbd> to jump anywhere
        </span>
      </footer>
    </div>
  );
}

export function ConsoleHub({ vms, onOpen, onCreate, loaded = true, loadError }) {
  const live = (vms || []).filter((v) => v.status === 'Running');
  return (
    <div className="hub-page story">
      <section className="story-band">
        <Reveal className="apple-chapter">
          <div className="kicker">Display</div>
          <h2>Consoles.</h2>
          <p>Open a live screen on any running guest, right in the browser.</p>
        </Reveal>
      </section>
      {live.length === 0 && !loaded ? (
        <div className="empty" style={{ minHeight: 320 }} role={loadError ? 'alert' : 'status'}>
          <div>
            <EmptyArt tone="violet" />
            <b>{loadError ? 'Couldn’t load machines' : 'Loading…'}</b>
            <p className="lede">{loadError || 'Fetching live data from your cluster.'}</p>
          </div>
        </div>
      ) : live.length === 0 ? (
        <div className="empty" style={{ minHeight: 320 }}>
          <div>
            <EmptyArt tone="violet" />
            <b>No running guests</b>
            <p className="lede">Start a machine, then open its console from here.</p>
            <div className="acts">
              <button className="pill" onClick={() => onCreate?.()}>
                Create a machine
                <ChevronRight size={16} />
              </button>
            </div>
          </div>
        </div>
      ) : (
        <div className="screen-grid">
          {live.map((v, i) => (
            <Reveal key={v.id} as="button" className="screen-card" delay={Math.min(i, 8) * 50} onClick={() => onOpen(v)}>
              <span className="screen">
                <span className="screen-glow" />
                <OsBadge name={v.os && v.os !== "—" ? v.os : v.name} size={46} />
                <span className="screen-play">
                  <Terminal size={14} /> Open console
                </span>
              </span>
              <span className="screen-meta">
                <b>{v.name}</b>
                <small>
                  {[v.os && v.os !== '—' ? v.os : null, v.ip && v.ip !== '—' ? v.ip : null].filter(Boolean).join(' · ') || v.status}
                </small>
              </span>
            </Reveal>
          ))}
        </div>
      )}
    </div>
  );
}

/** Which restarts were accepted and which were not; a failed one is never folded into a count. */
export function healSummary(r) {
  const failed = (r?.actions || []).filter((a) => a.error);
  const asked = (r?.healed ?? 0) + (r?.actions || []).filter((a) => a.in_progress).length;
  const head = `Restart requested for ${asked} of ${r?.unhealthy ?? '?'} unhealthy machine(s).`;
  return failed.length ? `${head}\n\nNot restarted:\n${failed.map((a) => `${a.namespace}/${a.vm}: ${a.error}`).join('\n')}` : head;
}

function headroomLine(h) {
  const part = (r, label) =>
    r && typeof r.headroom === 'number' ? `${label} ${r.headroom.toLocaleString()} of ${r.total.toLocaleString()} ${r.unit} free` : null;
  return (
    [
      part(h.cpu, 'CPU'),
      part(h.memory, 'memory'),
      typeof h.nodes === 'number' && `${h.nodes} node${h.nodes === 1 ? '' : 's'}`,
      typeof h.additional_avg_vms === 'number' && `room for about ${h.additional_avg_vms} more average VMs`,
    ]
      .filter(Boolean)
      .join(' · ') || 'Not available'
  );
}

export function SettingsPage({ theme, setTheme, showToast }) {
  const canWrite = useCanMutate();
  const [policy, setPolicy] = useState({ enabled: false, cooldown_secs: 600 });
  const [policyBusy, setPolicyBusy] = useState(false);
  const [policyRead, setPolicyRead] = useState(false);
  const [integrations, setIntegrations] = useState(null);
  const [about, setAbout] = useState({ versions: null, caps: null });
  const [headroom, setHeadroom] = useState(null);
  const [err, setErr] = useState('');

  useEffect(() => {
    let cancelled = false;
    const set = (fn) => (v) => {
      if (!cancelled) fn(v);
    };
    api
      .getSelfHealingPolicy()
      .then(set((p) => {
        setPolicy({ enabled: !!p.enabled, namespaces: p.namespaces || 'all', cooldown_secs: p.cooldown_secs || 600 });
        setPolicyRead(true);
      }))
      .catch((e) => set(setErr)(`Could not read the self-healing policy: ${e?.message || e}`));
    api
      .integrationsStatus()
      .catch(() => ({ integrations: [] }))
      .then(set((integ) => setIntegrations(Array.isArray(integ?.integrations) ? integ.integrations : Array.isArray(integ) ? integ : [])));
    api.platformVersions().catch(() => null).then(set((versions) => setAbout((a) => ({ ...a, versions }))));
    api.platformCapabilities().catch(() => null).then(set((caps) => setAbout((a) => ({ ...a, caps }))));
    api.capacityHeadroom().catch(() => null).then(set(setHeadroom));
    return () => {
      cancelled = true;
    };
  }, []);

  const savePolicy = async (next) => {
    setPolicyBusy(true);
    setErr('');
    try {
      await api.setSelfHealingPolicy(next);
      setPolicy(next);
    } catch (e) {
      setErr(e.message || String(e));
    } finally {
      setPolicyBusy(false);
    }
  };

  const findInteg = (ids) =>
    (integrations || []).find((i) => ids.includes(String(i.id || '').toLowerCase()) || ids.includes(String(i.name || '').toLowerCase()));

  const netra = findInteg(['netra']);
  const paqtra = findInteg(['paqtra']);
  const atlas = findInteg(['atlas']);
  const gryvia = findInteg(['gryvia']);
  const oidc = findInteg(['oidc', 'sso']);

  const integRow = (n, d, I, item) => {
    const detail = item?.configured ? item.endpoint || 'Configured' : d;
    const state = !integrations
      ? <span className="dim">Checking…</span>
      : !item?.configured
        ? <span className="dim">Not configured</span>
        : item.probe === 'failed'
          ? <Status s="Failed" />
          : <Status s="Healthy" />;
    return (
      <div className="srow2" key={n}>
        <I size={16} style={{ color: 'var(--accent)' }} />
        <div>
          <b>{n}</b>
          <small>{detail}</small>
        </div>
        <span className="r">{state}</span>
      </div>
    );
  };

  const kvVersion = about.versions;
  const verLabel = (v, fallback) => {
    if (v == null) return fallback;
    if (typeof v === 'string') return v;
    if (typeof v === 'object') {
      return (
        v.observedVersion ||
        v.operatorVersion ||
        v.targetVersion ||
        v.version ||
        v.phase ||
        null
      );
    }
    return String(v);
  };
  const versionLine = kvVersion
    ? [
        verLabel(kvVersion.kairon || kvVersion.kairon_version, null) && `Kairon ${verLabel(kvVersion.kairon || kvVersion.kairon_version, null)}`,
        verLabel(kvVersion.veyron || kvVersion.version, null),
      ]
        .filter(Boolean)
        .join(' · ') || 'Platform versions available'
    : 'Loading…';

  return (
    <div className="settings">
      {err && <div className="toast err" style={{ position: 'relative', top: 0, marginBottom: 12 }}>{err}</div>}
      <PageHero kicker="This console" title="Settings" lede="Theme, self-healing, and how this console connects to the cluster." />
      <div className="sgrid">
        <div className="scol">
          <div className="sgroup">
            <h3>Appearance</h3>
            <div className="sbox">
              <div className="srow2">
                <div>
                  <b>Theme</b>
                  <small>Saved on this device. Auto follows your system.</small>
                </div>
                <div className="seg r">
                  {['dark', 'light', 'system'].map((x) => (
                    <button key={x} className="tb" aria-pressed={theme === x} onClick={() => setTheme(x)}>
                      {x === 'system' ? 'auto' : x}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          </div>
          <div className="sgroup">
            <h3>Cluster</h3>
            <div className="sbox">
              <div className="srow2">
                <div>
                  <b>Auto-heal degraded machines</b>
                  <small>Restart Failed or Unknown machines (self-healing policy).</small>
                </div>
                <button
                  className="sw r"
                  role="switch"
                  aria-checked={policy.enabled}
                  disabled={policyBusy || !canWrite || !policyRead}
                  onClick={() => savePolicy({ ...policy, enabled: !policy.enabled })}
                >
                  <i />
                </button>
              </div>
              <div className="srow2">
                <div>
                  <b>Run self-healing now</b>
                  <small>Dry-run reports unhealthy machines; heal restarts them.</small>
                </div>
                <div className="r" style={{ display: 'flex', gap: 6 }}>
                  <button
                    className="btn sm secondary"
                    disabled={policyBusy || !canWrite}
                    onClick={async () => {
                      setPolicyBusy(true);
                      setErr('');
                      try {
                        const r = await api.runSelfHealing(false);
                        setErr('');
                        await notice({ title: 'Dry-run', message: (r?.unhealthy ?? 0) === 0
                            ? 'Every machine is healthy. Nothing would be restarted.'
                            : `${r.unhealthy} unhealthy machine${r.unhealthy === 1 ? '' : 's'} would be restarted.` });
                      } catch (e) {
                        setErr(e.message || String(e));
                      } finally {
                        setPolicyBusy(false);
                      }
                    }}
                  >
                    Dry-run
                  </button>
                  <button
                    className="btn sm warn"
                    disabled={policyBusy || !canWrite}
                    onClick={async () => {
                      if (!(await askConfirm({ title: 'Restart unhealthy machines?', message: 'Every machine in any namespace that reports Failed or Unknown is powered off and on again now.', confirmLabel: 'Restart them', danger: true }))) return;
                      setPolicyBusy(true);
                      setErr('');
                      try {
                        const r = await api.runSelfHealing(true);
                        await notice({ title: 'Self-healing', message: healSummary(r) });
                      } catch (e) {
                        setErr(e.message || String(e));
                      } finally {
                        setPolicyBusy(false);
                      }
                    }}
                  >
                    Heal
                  </button>
                </div>
              </div>
            </div>
          </div>
        </div>
        <div className="scol">
          <div className="sgroup">
            <h3>Integrations</h3>
            <div className="sbox">
              {integRow('Netra', 'Auto-detected in netra-system, or set VEYRON_NETRA_URL', Network, netra)}
              {integRow('Paqtra', 'Auto-detected in the paqtra namespace, or set VEYRON_PAQTRA_URL', Network, paqtra)}
              {integRow('Atlas storage', 'Configure via VEYRON_ATLAS_URL', Database, atlas)}
              {integRow('Gryvia GPU platform', 'Auto-detected in gryvia-system, or set VEYRON_GRYVIA_URL', Cpu, gryvia)}
              {integRow('Single sign-on', 'Configure via VEYRON_OIDC_*', Shield, oidc)}
            </div>
          </div>
          <div className="sgroup">
            <h3>AI tools from MCP servers</h3>
            <McpServersBox />
          </div>
          <div className="sgroup">
            <h3>Sign-in and provisioning</h3>
            <IdentityBox onToast={showToast} />
            <h3>Security: two-step verification</h3>
            <MfaBox onToast={showToast} />
          </div>
          <div className="sgroup">
            <h3>Backup and restore</h3>
            <StateBackupBox onToast={showToast} />
          </div>
          <div className="sgroup">
            <h3>About</h3>
            <div className="sbox">
              <div className="srow2">
                <Settings size={16} style={{ color: 'var(--accent)' }} />
                <div>
                  <b>Veyron Console</b>
                  <small>{versionLine}</small>
                </div>
              </div>
              {headroom && (
                <div className="srow2">
                  <div>
                    <b>Capacity headroom</b>
                    <small>{headroomLine(headroom)}</small>
                  </div>
                </div>
              )}
              {about.caps && (
                <div className="srow2">
                  <div>
                    <b>Capabilities</b>
                    <small>
                      {[
                        about.caps.live_migration && 'live migration',
                        about.caps.machine_backups && 'machine backups',
                        about.caps.machine_fork && 'VM fork',
                        about.caps.gpu_passthrough && 'GPU (DRA)',
                        about.caps.persistent_tpm_efi && 'persistent TPM/EFI',
                      ]
                        .filter(Boolean)
                        .join(' · ') || 'See /api/v1/platform/capabilities'}
                    </small>
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

export function ConsoleSheet({ vm, mode = 'console', onClose }) {
  const [logs, setLogs] = useState('');
  const [loading, setLoading] = useState(mode === 'logs');
  const [error, setError] = useState('');

  useEffect(() => {
    if (mode !== 'logs') return;
    let cancelled = false;
    setLoading(true);
    api
      .podLogs(vm.name, vm.ns || 'default')
      .then((t) => {
        if (!cancelled) setLogs(t);
      })
      .catch((e) => {
        if (!cancelled) setError(e.message || String(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [mode, vm.name, vm.ns]);
  const sheetRef = useRef(null);
  useFocusTrap(sheetRef);
  // Always open at step 1, whatever the browser scrolled to.
  useEffect(() => {
    const r = sheetRef.current;
    if (!r) return;
    r.scrollTop = 0;
    r.querySelector('.create-main')?.scrollTo?.(0, 0);
  }, []);

  return (
    <div className="scrim" onClick={onClose}>
      <div
        ref={sheetRef}
        className="sheet"
        role="dialog"
        aria-modal="true"
        aria-label={`${vm.name} ${mode === 'logs' ? 'logs' : 'console'}`}
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
        style={{ width: mode === 'console' ? 'min(960px, 96%)' : undefined }}
      >
        <div className="sheet-h">
          <Terminal size={15} />
          {vm.name} · {mode === 'logs' ? 'logs' : 'console'}
          <button className="tb x" onClick={onClose} aria-label="Close">
            <X size={15} />
          </button>
        </div>
        {mode === 'logs' ? (
          <LogsPanel text={logs} loading={loading} error={error} />
        ) : (
          <Suspense fallback={<div className="console"><div className="console-logs">Loading console…</div></div>}>
            <VncConsole vm={vm} />
          </Suspense>
        )}
        <div className="sheet-f">
          <button className="btn" onClick={() => navigator.clipboard?.writeText(vm.name)}>
            <Copy size={13} />
            Copy name
          </button>
          <button className="btn primary" onClick={onClose}>
            Done
          </button>
        </div>
      </div>
    </div>
  );
}

export const SIZE_PRESETS = [
  { id: 'S', label: 'Small', cpus: 2, memory: '4Gi', note: '2 vCPU · 4 GiB' },
  { id: 'M', label: 'Medium', cpus: 4, memory: '8Gi', note: '4 vCPU · 8 GiB' },
  { id: 'L', label: 'Large', cpus: 8, memory: '16Gi', note: '8 vCPU · 16 GiB' },
];
const SIZES = SIZE_PRESETS;
const FAMILY_ALIASES = /^(ubuntu|debian|fedora|centos|almalinux|rocky|opensuse|windows)$/;

function FitTag({ level }) {
  if (level === 'ok') return null;
  return <small className="size-fit">{level === 'never' ? 'Too big for any host' : 'No room right now'}</small>;
}

/** Under the name field: why the name cannot be used, and a one-click fix. */
export function NameProblem({ error, fix, onFix }) {
  if (!error) return null;
  return (
    <p id="create-name-err" className="ops-hint create-key-err" role="alert">
      {error}{' '}
      {fix && (
        <button type="button" className="btn sm secondary" onClick={onFix}>
          Use “{fix}”
        </button>
      )}
    </p>
  );
}

export function NewSheet({ res, templates, storageClasses, initialTemplate, duplicate, onClose, onCreate, user }) {
  const isVm = res.kind === 'VirtualMachine';
  const osTemplates = (templates || []).filter((t) => !FAMILY_ALIASES.test(t.name));
  const pickable = osTemplates.length ? osTemplates : templates || [];
  const dup = duplicate?.draft;
  const [name, setName] = useState(dup?.name || '');
  const [template, setTemplate] = useState(initialTemplate || preferredTemplate(pickable));
  const [sizeId, setSizeId] = useState(dup?.sizeId || 'M');
  // Kairon instance types (null until loaded or when the backend has none); '' = the S/M/L presets.
  const [types, setTypes] = useState(null);
  const [instanceType, setInstanceType] = useState('');
  const [cls, setCls] = useState(storageClasses?.[0]?.name || '');
  const [size, setSize] = useState(res.kind === 'Image' ? '20Gi' : '10Gi');
  const [url, setUrl] = useState('');
  const [sha256, setSha256] = useState('');
  const [format, setFormat] = useState('qcow2');
  const [cidr, setCidr] = useState('10.244.100.0/24');
  // Kairon image catalog: boot a VM from a catalog image or install from an ISO.
  const [catalog, setCatalog] = useState(null);
  const [boot, setBoot] = useState('template');
  const [catalogImage, setCatalogImage] = useState('');
  const [iso, setIso] = useState('');
  const [installSize, setInstallSize] = useState('60Gi');
  const [diskGb, setDiskGb] = useState(dup?.diskGb || '');
  // The key box holds typed, pasted and generated keys; ticked saved keys are added on top of it.
  const [typedKey, setSshKey] = useState('');
  const [pickedKeys, setPickedKeys] = useState([]);
  const sshKey = mergeKeys(typedKey, pickedKeys);
  const [cloud, setCloud] = useState({ text: '', error: '' });
  // A key pair made in this browser: the private half is shown here and nowhere else, so Create waits until it is saved.
  const [made, setMade] = useState(null);
  const [madeSaved, setMadeSaved] = useState(false);
  const [keygen, setKeygen] = useState('idle');
  const [canKeygen, setCanKeygen] = useState(true);
  useEffect(() => {
    canGenerateSshKey().then(setCanKeygen);
  }, []);
  // What the "no one can log in" box was ticked for; another image or boot source asks again.
  const [ackFor, setAckFor] = useState('');
  // Host room for the size warnings; stays empty when the user may not list hosts.
  const [room, setRoom] = useState([]);
  useEffect(() => {
    if (!isVm) return undefined;
    let live = true;
    Promise.all([api.listNodes(), api.listVms()])
      .then(([nodes, vms]) => live && setRoom(hostRoom(nodes, vms)))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [isVm]);
  // Image sheet: upload a file, or import a migrated disk by URL.
  const [mode, setMode] = useState('upload');
  const [file, setFile] = useState(null);
  const [imgKind, setImgKind] = useState('iso');
  const [imgOs, setImgOs] = useState('windows');
  const [progress, setProgress] = useState(null);
  useEffect(() => {
    if (!isVm && res.kind !== 'Image') return;
    let live = true;
    api
      .listMachineImages()
      .then((rows) => live && setCatalog(rows || []))
      .catch(() => live && setCatalog(null));
    return () => {
      live = false;
    };
  }, [isVm, res.kind]);
  useEffect(() => {
    if (!isVm) return undefined;
    let live = true;
    api
      .listInstanceTypes('default')
      .then((r) => live && setTypes(r?.items?.length ? r.items : null))
      .catch(() => live && setTypes(null));
    return () => {
      live = false;
    };
  }, [isVm]);
  const typeSeries = groupSeries(types);
  const chosenType = (types || []).find((t) => t.name === instanceType);
  const diskImages = (catalog || []).filter((m) => m.kind !== 'iso' && !m.deprecated);
  const isoImages = (catalog || []).filter((m) => m.kind === 'iso' && !m.deprecated);
  const preset = SIZES.find((s) => s.id === sizeId);
  const disk = diskChoice({ boot, input: diskGb, templateGb: (pickable.find((t) => t.name === template) || {}).disk });
  const o = osInfo(template);
  const login = loginChoice({ family: o.family, boot, hasKey: Boolean(sshKey.trim()) });
  const keyError = login.method === 'key' ? sshKeyError(sshKey) : '';
  const ackKey = `${template}|${boot}|${catalogImage}`;
  const acked = !login.ack || ackFor === ackKey;
  // The generated public key is still in the box; if it was edited away the private key is moot.
  const madeInUse = Boolean(made) && login.method === 'key' && sshKey.includes(made.publicKey);
  const madeOk = !madeInUse || madeSaved;
  const picked = chosenType || preset;
  const fit = sizeFit(room, picked.cpus, picked.memory);
  const [suggested, rerollName] = useSuggestedName(o.family, (res.rows || []).map((r) => r.name));
  const finalName = name || (isVm ? suggested : '');
  const nameError = isVm ? machineNameError(name) : '';
  const nameLine = summaryName({ name: isVm ? name : finalName, suggested: isVm ? suggested : '', error: nameError });
  const nameFix = nameError ? suggestMachineName(name) : '';

  const isImage = res.kind === 'Image';
  // Uploading needs the Kairon catalog; on KubeVirt the sheet stays import-only.
  const canUpload = isImage && catalog !== null;
  const isUpload = canUpload && mode === 'upload';
  const isImport = isImage && !isUpload;
  const canCreate =
    !!finalName &&
    !nameError &&
    progress === null &&
    (!isImport || (/^https?:\/\//.test(url.trim()) && /^(sha256:)?[0-9a-fA-F]{64}$/.test(sha256.trim()))) &&
    (!isUpload || !!file) &&
    (!isVm ||
      (!!template && (boot !== 'catalog' || !!catalogImage) && (boot !== 'iso' || !!iso) && !keyError && !(login.method === 'key' && cloud.error) && acked && madeOk && fit.level !== 'never' && !disk.error));
  const pickFile = (f) => {
    setFile(f);
    if (!f) return;
    const iso = /\.iso$/i.test(f.name);
    setImgKind(iso ? 'iso' : 'disk');
    if (!name) setName(f.name.replace(/\.[^.]+$/, '').toLowerCase().replace(/[^a-z0-9.-]/g, '-'));
  };
  const sheetRef = useRef(null);
  useFocusTrap(sheetRef);
  // Always open at step 1, whatever the browser scrolled to.
  useEffect(() => {
    const r = sheetRef.current;
    if (!r) return;
    r.scrollTop = 0;
    r.querySelector('.create-main')?.scrollTo?.(0, 0);
  }, []);
  const machineName = finalName || suggested;
  const keyFile = keyFileName(machineName);
  const generate = async () => {
    setKeygen('busy');
    try {
      const pair = await generateSshKeyPair(`veyron-${machineName}`);
      setMade(pair);
      setMadeSaved(false);
      setSshKey((cur) => [...parseKeys(cur), pair.publicKey].join('\n'));
      setAckFor('');
      setKeygen('idle');
    } catch {
      setKeygen('failed');
    }
  };
  const copy = (value) => navigator.clipboard?.writeText(value).catch(() => {});
  const download = () => {
    const url = URL.createObjectURL(new Blob([made.privateKey], { type: 'application/x-pem-file' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = keyFile;
    a.click();
    URL.revokeObjectURL(url);
  };
  const submit = async () => {
    if (isUpload) setProgress(0);
    try {
      await onCreate({
        name: finalName,
        template,
        cls,
        size: isVm && boot === 'iso' ? installSize : size,
        url,
        sha256,
        format,
        cidr,
        ...(isVm ? { ...(chosenType ? { instanceType } : { cpus: preset.cpus, memory: preset.memory }), boot, catalogImage, iso, diskSize: disk.diskSize, sshKey: login.method === 'key' ? sshKey : '', cloudConfig: login.method === 'key' ? cloud.text : '' } : {}),
        ...(isImage ? { mode: isUpload ? 'upload' : 'import', file, imgKind, os: imgOs, onProgress: setProgress } : {}),
      });
    } finally {
      setProgress(null);
    }
  };
  const formValues = {
    name: finalName, template, size: boot === 'iso' ? installSize : size, boot, catalogImage, iso, diskSize: disk.diskSize,
    ...(chosenType ? { instanceType } : { cpus: preset.cpus, memory: preset.memory }),
    sshKey: login.method === 'key' ? sshKey : '',
    cloudConfig: login.method === 'key' ? cloud.text : '',
  };
  const imageTitle = isUpload ? 'Add an image or ISO' : 'Import a migrated VM';
  // Preflight: ask the server what this machine would run into, a moment after the form stops changing.
  // Advisory only: a failure or a warning never disables Create.
  const [preflight, setPreflight] = useState(null);
  const preflightBody = isVm ? buildPreflightBody(formValues) : null;
  const pfKey = preflightBody ? preflightKey(preflightBody) : '';
  useEffect(() => {
    if (!pfKey) return undefined;
    const ctl = new AbortController();
    const t = setTimeout(() => {
      api
        .preflightCreate(JSON.parse(pfKey), ctl.signal)
        .then((r) => setPreflight(r))
        .catch(() => !ctl.signal.aborted && setPreflight(null));
    }, 600);
    return () => {
      clearTimeout(t);
      ctl.abort();
    };
  }, [pfKey]);
  const preflightLines = summarizePreflight(preflight);

  return (
    <div className="scrim" onClick={onClose}>
      <div
        ref={sheetRef}
        className={`sheet${isVm ? ' sheet--wide' : ''}`}
        role="dialog"
        aria-modal="true"
        aria-label={isVm ? 'Create a machine' : isImage ? imageTitle : `New ${res.kind}`}
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="sheet-h">
          <Plus size={15} />
          {isVm ? 'Create a machine' : isImage ? imageTitle : `New ${res.kind}`}
          <button className="tb x" onClick={onClose} aria-label="Close">
            <X size={15} />
          </button>
        </div>

        {isVm ? (
          <div className="create">
            <div className="create-main">
              <IntentPanel
                user={user}
                onUseSpec={(spec) => {
                  if (spec.template) setTemplate(spec.template);
                  if (spec.name) setName(spec.name);
                  const cpus = spec.cpus || 0;
                  setSizeId(cpus >= 8 ? 'L' : cpus >= 4 ? 'M' : 'S');
                  setInstanceType('');
                }}
              />

              <h3 className="create-step">
                <span>1</span> Choose an operating system
              </h3>
              <div className="os-pick">
                {pickable.length === 0 && <p className="ops-hint">No templates available.</p>}
                {pickable.map((t) => {
                  const info = osInfo(t.name);
                  return (
                    <button
                      key={t.id || t.name}
                      type="button"
                      className="os-opt"
                      aria-pressed={template === t.name}
                      onClick={() => setTemplate(t.name)}
                    >
                      <OsBadge name={t.name} size={34} />
                      <span>
                        <b>{info.label}</b>
                        <small>{t.custom ? 'custom template' : info.version}</small>
                      </span>
                    </button>
                  );
                })}
              </div>

              {(diskImages.length > 0 || isoImages.length > 0) && (
                <>
                  <h3 className="create-step">
                    <span>·</span> Boot from
                  </h3>
                  <div className="seg" style={{ width: 'fit-content', marginBottom: 10 }}>
                    {[
                      ['template', 'Template image'],
                      ...(diskImages.length ? [['catalog', 'Catalog image']] : []),
                      ...(isoImages.length ? [['iso', 'Install from ISO']] : []),
                    ].map(([id, label]) => (
                      <button key={id} type="button" className="tb" aria-pressed={boot === id} onClick={() => setBoot(id)}>
                        {label}
                      </button>
                    ))}
                  </div>
                  {boot === 'catalog' && (
                    <div className="field">
                      <label>Image</label>
                      <select value={catalogImage} onChange={(e) => setCatalogImage(e.target.value)}>
                        <option value="">Choose an image…</option>
                        {diskImages.map((m) => (
                          <option key={m.name} value={m.name}>
                            {m.display_name || m.name}
                            {m.version ? ` (${m.version})` : ''}
                          </option>
                        ))}
                      </select>
                    </div>
                  )}
                  {boot === 'iso' && (
                    <>
                      <div className="field">
                        <label>Install media</label>
                        <select value={iso} onChange={(e) => setIso(e.target.value)}>
                          <option value="">Choose an ISO…</option>
                          {isoImages.map((m) => (
                            <option key={m.name} value={m.name}>
                              {m.display_name || m.name}
                            </option>
                          ))}
                        </select>
                      </div>
                      <div className="field">
                        <label>Disk size</label>
                        <input value={installSize} onChange={(e) => setInstallSize(e.target.value)} />
                      </div>
                      <p className="ops-hint">
                        Starts with a blank disk and the ISO in the CD drive; finish setup from the console. Windows
                        templates also get the virtio-win driver CD when that image is in the catalog.
                      </p>
                    </>
                  )}
                </>
              )}

              <h3 className="create-step">
                <span>2</span> Pick a size
              </h3>
              <small className="ops-hint size-heading">Quick sizes</small>
              <div className="size-pick">
                {SIZES.map((s) => {
                  const f = sizeFit(room, s.cpus, s.memory);
                  return (
                    <button
                      key={s.id}
                      type="button"
                      className="size-opt"
                      aria-pressed={!chosenType && sizeId === s.id}
                      disabled={f.level === 'never'}
                      title={f.why || undefined}
                      onClick={() => {
                        setSizeId(s.id);
                        setInstanceType('');
                      }}
                    >
                      <b>{s.id}</b>
                      <span>{s.label}</span>
                      <small>{s.note}</small>
                      <FitTag level={f.level} />
                    </button>
                  );
                })}
              </div>
              {typeSeries.map((g) => (
                <div key={g.id} className="size-series">
                  <small className="ops-hint size-heading">{g.label}</small>
                  <div className="size-pick">
                    {g.items.map((t) => {
                      const f = sizeFit(room, t.cpus, t.memory);
                      return (
                        <button
                          key={t.name}
                          type="button"
                          className="size-opt"
                          aria-pressed={instanceType === t.name}
                          disabled={f.level === 'never'}
                          aria-label={`${g.label} ${sizeLabel(t.name)}, ${sizeNote(t.cpus, t.memory)}`}
                          title={f.why || (t.installed ? t.name : `${t.name} (installed on first use)`)}
                          onClick={() => setInstanceType(instanceType === t.name ? '' : t.name)}
                        >
                          <b>{sizeLabel(t.name)}</b>
                          <small>{sizeNote(t.cpus, t.memory)}</small>
                          <FitTag level={f.level} />
                        </button>
                      );
                    })}
                  </div>
                </div>
              ))}

              {fit.why && (
                <p className="ops-hint create-key-err" role={fit.level === 'never' ? 'alert' : 'status'}>
                  {fit.why}
                  {fit.level === 'never' ? ' Pick a smaller size.' : ''}
                </p>
              )}
              {room.length > 0 && <p className="ops-hint">Greyed sizes are larger than any host can give one machine.</p>}
              {disk.show && (
                <label className="create-disk">
                  <span>Root disk (GiB)</span>
                  <input
                    type="text"
                    inputMode="numeric"
                    value={diskGb}
                    onChange={(e) => setDiskGb(e.target.value)}
                    placeholder={disk.placeholder}
                    aria-label="Root disk in GiB"
                    aria-invalid={Boolean(disk.error)}
                    spellCheck={false}
                  />
                  <small className="ops-hint" role={disk.error ? 'alert' : undefined}>
                    {disk.error || `Leave empty for ${disk.fallback} GiB. A small root disk fills up quickly.`}
                  </small>
                </label>
              )}

              <h3 className="create-step">
                <span>3</span> Name it
              </h3>
              <input
                className="create-name"
                value={name}
                onChange={(e) => setName(e.target.value)}
                onKeyDown={(e) => e.key === 'Enter' && canCreate && submit()}
                placeholder={suggested}
                aria-label="Machine name"
                aria-invalid={Boolean(nameError)}
                aria-describedby={nameError ? 'create-name-err' : undefined}
                spellCheck={false}
                autoCapitalize="none"
              />
              <NameReroll onClick={rerollName} disabled={Boolean(name)} />
              <NameProblem error={nameError} fix={nameFix} onFix={() => setName(nameFix)} />

              <h3 className="create-step">
                <span>4</span> How will you log in?
              </h3>
              {login.method === 'key' && (
                <textarea
                  className="create-key"
                  rows={3}
                  value={typedKey}
                  onChange={(e) => {
                    setSshKey(e.target.value);
                    setAckFor('');
                  }}
                  placeholder="Paste an SSH public key: ssh-ed25519 AAAA… you@host"
                  spellCheck={false}
                  aria-label="SSH public key"
                  aria-invalid={Boolean(keyError)}
                  aria-describedby="create-key-hint"
                />
              )}
              {login.method === 'key' && (
                <div className="create-keygen">
                  <button type="button" className="btn sm secondary" onClick={generate} disabled={!canKeygen || keygen === 'busy'}>
                    {keygen === 'busy' ? 'Generating…' : made ? 'Generate another key pair' : 'Generate a key pair for me'}
                  </button>
                  <span className="ops-hint">or paste your own public key above. Several keys can go on separate lines.</span>
                  {!canKeygen && (
                    <p className="ops-hint create-key-err" role="alert">
                      This browser cannot generate SSH keys. Make one with <code>ssh-keygen -t ed25519</code> and paste the .pub file.
                    </p>
                  )}
                  {keygen === 'failed' && (
                    <p className="ops-hint create-key-err" role="alert">The key could not be generated. Paste a public key instead.</p>
                  )}
                </div>
              )}
              {login.method === 'key' && (
                <SavedKeys
                  typed={typedKey}
                  picked={pickedKeys}
                  setPicked={(v) => {
                    setPickedKeys(v);
                    setAckFor('');
                  }}
                  onAdd={(k) => {
                    setSshKey((cur) => mergeKeys(cur, [k]));
                    setAckFor('');
                  }}
                />
              )}
              {madeInUse && (
                <div className="create-keypair" aria-label="Generated SSH key">
                  <p className="ops-hint">
                    <strong>Private key.</strong> Veyron never sees it and cannot show it again. Save it as <code>~/.ssh/{keyFile}</code> and run{' '}
                    <code>chmod 600 ~/.ssh/{keyFile}</code>.
                  </p>
                  <textarea className="create-key" rows={7} readOnly value={made.privateKey} onFocus={(e) => e.target.select()} aria-label="SSH private key" />
                  <div className="create-keygen">
                    <button type="button" className="btn sm secondary" onClick={() => copy(made.privateKey)}>Copy private key</button>
                    <button type="button" className="btn sm secondary" onClick={download}>Download {keyFile}</button>
                    <button type="button" className="btn sm secondary" onClick={() => copy(made.publicKey)}>Copy public key</button>
                  </div>
                  <p className="ops-hint">Add this to <code>~/.ssh/config</code>. The address and port are shown once the machine is created.</p>
                  <pre className="create-keyconf">{sshConfigBlock({ machine: machineName, file: keyFile, user: templateLoginUser(templates, template) })}</pre>
                  <div className="create-keygen">
                    <button type="button" className="btn sm secondary" onClick={() => copy(sshConfigBlock({ machine: machineName, file: keyFile, user: templateLoginUser(templates, template) }))}>Copy SSH config</button>
                  </div>
                  <label className="create-ack">
                    <input type="checkbox" checked={madeSaved} onChange={(e) => setMadeSaved(e.target.checked)} />
                    <span>I have saved the private key. It cannot be shown again.</span>
                  </label>
                </div>
              )}
              <p id="create-key-hint" className={`ops-hint${keyError ? ' create-key-err' : ''}`} role={keyError ? 'alert' : undefined}>
                {keyError || login.hint}
              </p>
              {login.method === 'key' && <CloudConfig keysText={sshKey} onChange={setCloud} />}
              {login.ack && (
                <label className="create-ack">
                  <input type="checkbox" checked={ackFor === ackKey} onChange={(e) => setAckFor(e.target.checked ? ackKey : '')} />
                  <span>{login.ack}</span>
                </label>
              )}
              {login.ack && login.method === 'key' && canKeygen && (
                <button type="button" className="btn sm secondary" onClick={generate} disabled={keygen === 'busy'}>
                  {keygen === 'busy' ? 'Generating…' : 'Generate a key pair instead'}
                </button>
              )}
            </div>
            <aside className="create-summary">
              <OsBadge name={template} size={64} />
              <h4>{nameLine.text}</h4>
              {nameLine.note && (
                <small className={`ops-hint${nameError ? ' create-key-err' : ''}`}>{nameLine.note}</small>
              )}
              <p>
                {o.label} {o.version}
              </p>
              <dl>
                <dt>Size</dt>
                <dd>{chosenType ? sizeNote(chosenType.cpus, chosenType.memory) : preset.note}</dd>
                <dt>Template</dt>
                <dd className="mono">{template || '—'}</dd>
                {boot !== 'template' && (
                  <>
                    <dt>{boot === 'iso' ? 'Installs from' : 'Image'}</dt>
                    <dd className="mono">{(boot === 'iso' ? iso : catalogImage) || '—'}</dd>
                  </>
                )}
                <dt>Login</dt>
                <dd>{keyError ? '—' : login.summary}</dd>
                <dt>Starts</dt>
                <dd>Immediately</dd>
              </dl>
              <SnapshotCreateNotice />
              {preflightLines.length > 0 && (
                <div className="create-preflight" role="status" aria-label="Preflight">
                  {preflightLines.map((l) => (
                    <p key={l.id} className={`ops-hint preflight-${l.tone}`}>
                      {l.tone === 'warn' ? 'Warning: ' : ''}
                      {l.text}
                      {l.detail && l.detail.map((d) => <small key={d} className="preflight-detail">{d}</small>)}
                    </p>
                  ))}
                  <small className="ops-hint">Advisory: from the cluster as it is now, not a reservation.</small>
                </div>
              )}
              {duplicate?.note && <p className="ops-hint" role="status">{duplicate.note}</p>}
              <CopyCommand values={formValues} instanceSize={chosenType} />
              <button className="btn primary create-go" disabled={!canCreate} onClick={submit}>
                Create machine
              </button>
              {!acked && <p className="ops-hint">Add an SSH key, or tick the box under “How will you log in?”.</p>}
            </aside>
          </div>
        ) : (
          <>
            <div style={{ padding: '8px 0' }}>
              <div className="field">
                <label>Name</label>
                <input value={name} onChange={(e) => setName(e.target.value)} placeholder={`e.g. ${res.rows[0]?.name || 'name'}`} />
              </div>
              {res.kind === 'PersistentVolumeClaim' && (
                <>
                  <div className="field">
                    <label>Class</label>
                    <select value={cls} onChange={(e) => setCls(e.target.value)}>
                      <option value="">(default)</option>
                      {(storageClasses || []).map((p) => (
                        <option key={p.id || p.name} value={p.name}>
                          {p.cls || p.name}
                        </option>
                      ))}
                    </select>
                  </div>
                  <div className="field">
                    <label>Size</label>
                    <input value={size} onChange={(e) => setSize(e.target.value)} />
                  </div>
                </>
              )}
              {canUpload && (
                <div className="seg" style={{ width: 'fit-content', margin: '4px 0 10px' }}>
                  {[
                    ['upload', 'Upload a file'],
                    ['import', 'Import a migrated VM'],
                  ].map(([id, label]) => (
                    <button key={id} type="button" className="tb" aria-pressed={mode === id} onClick={() => setMode(id)}>
                      {label}
                    </button>
                  ))}
                </div>
              )}
              {isUpload && (
                <>
                  <p className="ops-hint">
                    Adds an ISO (install media) or a disk image (qcow2, raw, VMDK, VHD/VHDX, OVA) to the Kairon image
                    catalog. Nodes download it from Veyron and check it against its SHA-256.
                  </p>
                  <div className="field">
                    <label>File</label>
                    <input type="file" accept=".iso,.qcow2,.img,.raw,.vmdk,.vhd,.vhdx,.ova" onChange={(e) => pickFile(e.target.files?.[0] || null)} />
                  </div>
                  <div className="field">
                    <label>Use as</label>
                    <select value={imgKind} onChange={(e) => setImgKind(e.target.value)}>
                      <option value="iso">Install media (ISO)</option>
                      <option value="disk">Boot disk</option>
                    </select>
                  </div>
                  <div className="field">
                    <label>OS</label>
                    <select value={imgOs} onChange={(e) => setImgOs(e.target.value)}>
                      <option value="windows">Windows</option>
                      <option value="linux">Linux</option>
                    </select>
                  </div>
                  {progress !== null && (
                    <p className="ops-hint" role="status">
                      Uploading… {Math.round(progress * 100)}%
                    </p>
                  )}
                </>
              )}
              {isImport && (
                <>
                  <p className="ops-hint">
                    Boots a disk converted by h2kvm (or any qcow2/raw/OVA/VMDK/VHD) as a Kairon machine. The node
                    downloads it from the URL and checks it against the SHA-256.
                  </p>
                  <div className="field">
                    <label>Disk URL</label>
                    <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://…/web01.qcow2" />
                  </div>
                  <div className="field">
                    <label>SHA-256</label>
                    <input value={sha256} onChange={(e) => setSha256(e.target.value)} placeholder="sha256sum of the file" />
                  </div>
                  <div className="field">
                    <label>Format</label>
                    <select value={format} onChange={(e) => setFormat(e.target.value)}>
                      {['qcow2', 'raw', 'ova', 'vmdk', 'vhd', 'vhdx'].map((f) => (
                        <option key={f} value={f}>
                          {f}
                        </option>
                      ))}
                    </select>
                  </div>
                </>
              )}
              {res.kind === 'Network' && (
                <div className="field">
                  <label>CIDR</label>
                  <input value={cidr} onChange={(e) => setCidr(e.target.value)} placeholder="10.244.100.0/24" />
                </div>
              )}
            </div>
            <div className="sheet-f">
              <button className="btn" onClick={onClose}>
                Cancel
              </button>
              <button className="btn primary" disabled={!canCreate} onClick={submit}>
                Create
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}

const LOGIN_STORY = [
  {
    name: 'Veyron',
    title: 'One place for every VM.',
    body: 'Create, console, snapshot, patch and migrate from the browser, the API or the CLI. Day-2 operations, SSO and a SOC are built in.',
  },
  {
    name: 'Kairon',
    title: 'No pod per VM.',
    body: 'Machines run straight on KVM: 7.4x faster to SSH than KubeVirt with five VMs, and a 14x lighter control plane.',
  },
  {
    name: 'FluxVM',
    title: 'Four hypervisors, one API.',
    body: 'QEMU/KVM for Windows and full VMs, Cloud Hypervisor, Firecracker microVMs or FluxVM’s own. No libvirt, no XML.',
  },
];

/** apple.com Account-style sign-in: username first, then the password field slides in. */
export function Login({ onSubmit, error }) {
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [step, setStep] = useState('user');
  const [shown, setShown] = useState(error || '');
  const [submitting, setSubmitting] = useState(false);
  const passRef = useRef(null);
  const userRef = useRef(null);

  useEffect(() => {
    if (error) setShown(error);
  }, [error]);

  // Also after a refused sign-in: the field is disabled while submitting, so it can only take
  // focus once that has ended.
  useEffect(() => {
    if (step === 'pass' && !submitting) passRef.current?.focus();
  }, [step, submitting]);

  const handleSubmit = async (e) => {
    e.preventDefault();
    if (step === 'user') {
      if (!username.trim()) {
        userRef.current?.focus();
        return;
      }
      setShown('');
      setStep('pass');
      return;
    }
    if (!password) {
      passRef.current?.focus();
      return;
    }
    setShown('');
    setSubmitting(true);
    try {
      await onSubmit(username.trim(), password);
    } catch (err) {
      setShown(loginErrorMessage(err));
      setPassword('');
    } finally {
      setSubmitting(false);
    }
  };

  const arrow = (label) => (
    <button type="submit" className="siw-go" aria-label={label} disabled={submitting}>
      {submitting ? <RefreshCw size={16} className="spin" /> : <ArrowRight size={18} />}
    </button>
  );

  return (
    <PremiumLoginShell
      productName="Veyron"
      eyebrow="Veyron · Zyvor"
      heroTitle="Real VMs. One console."
      heroLede="Fleet, storage, snapshots and day‑2 operations for your virtual machines."
      footer={
        <section className="login-story" aria-label="Why Veyron">
          {LOGIN_STORY.map((s) => (
            <div key={s.name}>
              <p className="login-story-name">{s.name}</p>
              <b>{s.title}</b>
              <p>{s.body}</p>
            </div>
          ))}
        </section>
      }
    >
      <form className="card login-card" onSubmit={handleSubmit} noValidate>
        <h1>Sign in to Veyron.</h1>
        <div className={`siw${step === 'pass' ? ' siw--pass' : ''}${shown ? ' siw--err' : ''}`}>
          <div className="siw-field">
            <input
              ref={userRef}
              id="siw-user"
              value={username}
              placeholder=" "
              onChange={(e) => {
                setUsername(e.target.value);
                setShown('');
                if (step === 'pass') {
                  setStep('user');
                  setPassword('');
                }
              }}
              autoFocus
              autoComplete="username"
              autoCapitalize="none"
              spellCheck={false}
              disabled={submitting}
              aria-invalid={Boolean(shown)}
            />
            <label htmlFor="siw-user">Username</label>
            {step === 'user' && arrow('Continue')}
          </div>
          {step === 'pass' && (
            <div className="siw-field siw-field--pass">
              <input
                ref={passRef}
                id="siw-pass"
                type="password"
                value={password}
                placeholder=" "
                onChange={(e) => {
                  setPassword(e.target.value);
                  setShown('');
                }}
                autoComplete="current-password"
                disabled={submitting}
                aria-invalid={Boolean(shown)}
              />
              <label htmlFor="siw-pass">Password</label>
              {arrow('Sign in')}
            </div>
          )}
        </div>
        <LoginError message={shown} />
        <SsoButton />
        <PasswordHelp />
      </form>
    </PremiumLoginShell>
  );
}
