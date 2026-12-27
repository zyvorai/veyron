import { forkDisabledReason } from './forkGate.js';
import { sshForwardHint } from './access.js';
import { buildCreateBody } from './createCommand.js';
import { duplicateDraft, duplicateNote } from './duplicateMachine.js';
import { useState, useEffect, useMemo, useRef, useCallback, lazy, Suspense } from 'react';
import {
  Trash2, X, Info, RefreshCw, Download, Activity, Sparkles, ChevronRight,
} from 'lucide-react';
import {
  api, getToken, clearSession, getAuthUser, UNAUTHORIZED_EVENT, unwrap, mapNode,
} from './api.js';
import { confirmDestroy, deletePrompt, deletePlan, bulkFailures, backupRestorePlan, hostPrompt, powerPrompt, offerStop } from './destructive.js';
import {
  POWER_POLL_MS, POWER_VERBS, beginOps, ackOps, dropOps, reconcileOps, timeoutMessage, decorateRows,
  failureMessage, serverBusy, mayOvertake,
} from './powerOps.js';
import { eligibleTargets, noTargetMessage, followMigration } from './migration.js';
import { readThemePref, writeThemePref, nextTheme, resolveTheme, systemPrefersDark, applyTheme } from './theme.js';
import { TONE_BY_PAGE, PAGE_ORDER, pageLabel, pageBlurb, cardMeta, RES_META } from './resources.js';
import { useResources } from './useResources.js';
import { createBody, scheduleAction } from './snapshotSchedules.js';
import { Table } from './Table.jsx';
import { Inspector, ACT } from './Inspector.jsx';
import { ConnectDialog } from './ConnectDialog.jsx';
import { Mission, ConsoleHub, SettingsPage, ConsoleSheet, NewSheet, Login, SIZE_PRESETS } from './pages.jsx';
const chapter = (name) => lazy(() => import('./chapters.jsx').then((m) => ({ default: m[name] })));
const EnterprisePage = lazy(() => import('./EnterprisePage.jsx'));
const MonitoringPage = chapter('MonitoringPage');
const TopologyPage = chapter('TopologyPage');
const DrPage = chapter('DrPage');
const NetraPage = chapter('NetraPage');
const GryviaPage = chapter('GryviaPage');
const PaqtraPage = chapter('PaqtraPage');
const NetworkAccessPage = lazy(() => import('./NetworkAccess.jsx').then((m) => ({ default: m.NetworkAccessPage })));
const MaintenancePage = lazy(() => import('./Maintenance.jsx').then((m) => ({ default: m.MaintenancePage })));
const insight = (name) => lazy(() => import('./insights.jsx').then((m) => ({ default: m[name] })));
const INSIGHTS = {
  costs: insight('CostsPage'),
  slo: insight('SloPage'),
  compliance: insight('CompliancePage'),
  hunting: insight('HuntingPage'),
  users: insight('UsersPage'),
  tenancy: lazy(() => import('./Tenancy.jsx').then((m) => ({ default: m.TenancyPage }))),
  gitops: insight('GitopsPage'),
  clusters: insight('ClustersPage'),
  fleet: lazy(() => import('./Fleet.jsx').then((m) => ({ default: m.FleetPage }))),
  storagehealth: insight('StorageHealthPage'),
  cilium: insight('CiliumPage'),
  health: lazy(() => import('./HealthPage.jsx').then((m) => ({ default: m.HealthPage }))),
};
const aiPage = (name) => lazy(() => import('./aipages.jsx').then((m) => ({ default: m[name] })));
const AI_PAGE_COMPONENTS = {
  ai: aiPage('AiHomePage'),
  proposals: aiPage('ProposalsPage'),
  investigations: aiPage('InvestigationsPage'),
  sandboxes: aiPage('SandboxesPage'),
  models: aiPage('ModelsPage'),
};
import { Status } from './status.jsx';
import { SetupWizard } from './Setup.jsx';
import { setupApi, setToken, setAuthUser } from './api.js';
import { consumeSsoHash, takeSsoError } from './identity.js';
import { shouldShowSetup } from './setupWizard.js';
import { GlobalNav } from './GlobalNav.jsx';
import { CommandPalette } from './CommandPalette.jsx';
import { resolvePendingVerb } from './vmVerbs.js';
import { canAct, canMutate, normRole, RoleContext, VmRowsContext, SavingContext } from './roles.js';
import { InvestigationStrip } from './InvestigationStrip.jsx';
import { Assistant } from './Assistant.jsx';
import { OsBadge } from './story.jsx';
import { ListToolbar, ListSummary, ListEmpty, emptyHint } from './ListChrome.jsx';
import { useFocusTrap } from './a11y.js';
import { askConfirm, askText, askForm, notice, DialogProvider } from './Dialogs.jsx';
import { SnapshotBanner, ScheduleNote, useSchedulesBlocked } from './SnapshotBanner.jsx';
import { canRestore, restorePlan, snapshotFailure, validMachineName } from './snapshotCaps.js';
import { quotaHero } from './quotaMath.js';
import { UNFINISHED, savingBlock, savingKeys, usePendingSaves } from './inFlight.js';
import { showCommand, mergeShown } from './commands.js';
import { stepQuestion, workloadStep, podStep, containerStep, visibleContainerActs, visibleWorkloadActs } from './workloadActions.js';
import { attentionItems, controlBlock, controlFlag, cycleFirst, lostVm, machineTiles, warnCount } from './attention.js';
import { noSuchPage, parseVmRoute, sameVmRoute, unknownRoute, vmHash, vmRouteFor } from './routes.js';
import { VmPage } from './VmPage.jsx';
import { BellList } from './BellList.jsx';
import { BACKUP_NOTE, backupTarget, backupActionBlock, backupChoices } from './backups.js';
import { BackupSchedules } from './BackupSchedules.jsx';
import { Channels } from './Channels.jsx';
import { Leases } from './Leases.jsx';
import { ContentLibraryPage } from './ContentLibrary.jsx';
import { AppsPage } from './Apps.jsx';
import { MachineHealth } from './MachineHealth.jsx';
import { FailoverPage, ProtectionReportPage } from './FleetReports.jsx';
import { TimelinePage } from './Timeline.jsx';
import { NodeFencingPage } from './NodeFencing.jsx';
import { RemediationPage } from './Remediation.jsx';
import { DrPlansPage } from './DrPlans.jsx';
import { PatchCenterPage } from './PatchCenter.jsx';
import { ChangeApprovalsPage } from './ChangeApprovals.jsx';
import { MaintenanceWindowsPage } from './MaintenanceWindows.jsx';
import { ComplianceFrameworksPage } from './ComplianceFrameworks.jsx';
import { SlaPage } from './Sla.jsx';
import { StatusPageEditor } from './StatusPageEditor.jsx';
import { Balancer } from './Balancer.jsx';
import { Autoscaler } from './Autoscaler.jsx';
import { MachineGroups } from './MachineGroups.jsx';
import { BatchMigration } from './BatchMigration.jsx';
import { Discovery } from './Discovery.jsx';
import { GuidedRestore } from './GuidedRestore.jsx';
import { PowerSchedules } from './PowerSchedules.jsx';
import { diagnose } from './remedies.js';
import { runRemedy } from './remedyRun.js';
import { AtlasSnapshotsPanel, ImportsPanel, InstanceTypesPanel, NotificationTest } from './ApiOnlyPanels.jsx';
import { SetupSteps } from './SetupSteps.jsx';
import { emptyFindingsTitle, scanNotice, scoreLabel } from './securityScan.js';

const DELETING_TTL_MS = 2 * 60 * 1000;

function pageFromHash() {
  // A VM's own page is part of Machines: same data, same actions.
  if (parseVmRoute(window.location.hash)) return 'vms';
  const id = window.location.hash.replace(/^#\/?/, '');
  return PAGE_ORDER.includes(id) ? id : 'mission';
}

// Read once at load, before the hash is rewritten to the page actually shown.
const bootRoute = unknownRoute(window.location.hash);

/** Summary figures above a resource table: [count, label, warn?]. */
const sumBy = (rows, k) => rows.reduce((a, r) => a + (Number(r[k]) || 0), 0);

/** Per-page headline numbers; pages not listed get total / healthy / need a look. */
const PAGE_METRICS = {
  recommendations: (rows, count) => [
    [rows.length, 'ideas'],
    [count((r) => /high|critical/i.test(r.status)), 'high priority', true],
  ],
  events: (rows, count) => [
    [rows.length, 'recent'],
    [count((r) => r.status === 'Warning'), 'warnings', true],
  ],
  incidents: (rows, count, meta) => [
    [meta?.open ?? count((r) => r.status !== 'Resolved'), 'open in the timeline', true],
    [meta?.critical ?? count((r) => /crit/i.test(r.status)), 'critical', true],
    [meta?.resolved24h ?? 0, 'resolved in 24h'],
  ],
  findings: (rows, count, meta) => [
    ...(meta?.score != null ? [[meta.score, scoreLabel(meta.scope)]] : []),
    [rows.length, 'findings'],
    [count((r) => /high|critical/i.test(r.status)), 'high or critical', true],
  ],
  audit: (rows, count) => [
    [rows.length, 'entries'],
    [new Set(rows.map((r) => r.user).filter((u) => u && u !== '—')).size, 'actors'],
    [count((r) => r.status === 'Failed'), 'failed', true],
  ],
  operators: (rows, count) => [
    [rows.length, 'operators'],
    [count((r) => r.status === 'Running'), 'running'],
    [count((r) => r.status !== 'Running'), 'need a look', true],
  ],
  helm: (rows, count) => [
    [rows.length, 'releases'],
    [count((r) => r.status === 'deployed'), 'deployed'],
    [count((r) => !/deployed|superseded/.test(r.status)), 'need a look', true],
  ],
  // Namespaces without a ResourceQuota get a placeholder row; only real quota objects count.
  quotas: (rows) => quotaHero(rows),
  crds: (rows, count) => [
    [rows.length, 'definitions'],
    [count((r) => r.count > 0), 'in use'],
    [sumBy(rows, 'count'), 'objects'],
  ],
  containers: (rows, count) => [
    [rows.length, 'containers'],
    [count((r) => r.status === 'Running'), 'running'],
    [count((r) => r.status === 'Failed'), 'failed', true],
  ],
  workloads: (rows, count) => [
    [rows.length, 'workloads'],
    [count((r) => r.status === 'Ready'), 'ready'],
    [count((r) => r.status !== 'Ready'), 'need a look', true],
  ],
  // Catalog images carry no health state, so do not score them as healthy or not.
  images: (rows, count) => [
    [rows.length, 'images'],
    [count((r) => r.kind !== 'iso'), 'boot disks'],
    [count((r) => r.kind === 'iso'), 'ISOs'],
  ],
  orphans: (rows) => [[rows.length, 'unattached claims', true]],
  schedules: (rows, count) => [
    [rows.length, 'schedules'],
    [count((r) => r.status === 'Enabled'), 'enabled'],
  ],
  netpols: (rows) => [[rows.length, 'policies']],
};

const OK_STATUSES = ['Running', 'Ready', 'Bound', 'Healthy', 'Succeeded', 'Up'];

function pageMetrics(page, rows, { okRows, warnRows, podSummary, includeCompleted, meta }) {
  const count = (f) => rows.filter(f).length;
  if (PAGE_METRICS[page]) return PAGE_METRICS[page](rows, count, meta);
  if (page === 'templates') {
    return [
      [rows.length, 'templates'],
      [count((r) => !r.custom && r.os !== 'windows' && r.os !== '—'), 'Linux'],
      [count((r) => r.os === 'windows'), 'Windows'],
    ];
  }
  if (page === 'alerts' || page === 'soc') {
    return [
      [rows.length, 'total'],
      [count((r) => /^warn/i.test(r.severity) && !/resolved/i.test(r.status)), 'warning', true],
      [count((r) => /^(crit|high|error)/i.test(r.severity) && !/resolved/i.test(r.status)), 'critical', true],
    ];
  }
  if (page === 'vms') {
    const t = machineTiles(rows, OK_STATUSES);
    return [
      [t.total, 'total'],
      [t.healthy, 'healthy'],
      ...(t.starting ? [[t.starting, 'starting']] : []),
      ...(t.stopped ? [[t.stopped, 'stopped']] : []),
      [t.attention, 'need a look', true],
    ];
  }
  const out = [
    [rows.length, page === 'pods' ? 'shown' : 'total'],
    [okRows, 'healthy'],
    [warnRows, 'need a look', true],
  ];
  if (page === 'pods' && !includeCompleted && podSummary) {
    out.push([(podSummary.succeeded || 0) + (podSummary.failed || 0), 'completed hidden']);
  }
  return out;
}

const haystacks = new WeakMap();
function haystack(row) {
  let h = haystacks.get(row);
  if (h == null) {
    h = Object.values(row)
      .filter((v) => v != null && typeof v !== 'object' && typeof v !== 'function')
      .join(' ')
      .toLowerCase();
    haystacks.set(row, h);
  }
  return h;
}

function downloadCsv(filename, cols, rows) {
  const header = cols.map((c) => c[1] || c[0]).join(',');
  const body = rows
    .map((r) =>
      cols
        .map((c) => {
          const v = r[c[0]] ?? '';
          const s = String(v).replace(/"/g, '""');
          return /[",\n]/.test(s) ? `"${s}"` : s;
        })
        .join(','),
    )
    .join('\n');
  const blob = new Blob([`${header}\n${body}\n`], { type: 'text/csv;charset=utf-8' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

/** Actions the server only accepts: the work goes on after the answer, so do not call it done. */
const DONE_MESSAGE = {
  restore: 'Restore requested; it continues in the background',
  run: 'Requested; the status shows here',
  reboot: 'Reboot requested',
  resize: 'Resize requested',
};

export default function App() {
  const [theme, setThemeState] = useState(readThemePref);
  const setTheme = useCallback((t) => {
    setThemeState(t);
    writeThemePref(t);
  }, []);
  const cycleTheme = useCallback(() => setTheme(nextTheme(theme)), [theme, setTheme]);
  // 'system' follows the OS live; the resolved value drives the whole console.
  const [osDark, setOsDark] = useState(systemPrefersDark);
  useEffect(() => {
    const mq = window.matchMedia?.('(prefers-color-scheme: dark)');
    if (!mq) return undefined;
    const on = (e) => setOsDark(e.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, []);
  const shownTheme = resolveTheme(theme, osDark);
  const [authed, setAuthed] = useState(() => {
    // Coming back from single sign-on: take the token (or error) out of the address bar first.
    consumeSsoHash({ setToken, setAuthUser });
    return !!getToken();
  });
  // First-run gate: the server says whether the setup wizard is still pending.
  const [setupPending, setSetupPending] = useState(false);
  useEffect(() => {
    let live = true;
    setupApi.status().then((s) => live && setSetupPending(shouldShowSetup(s))).catch(() => {});
    return () => { live = false; };
  }, []);
  useEffect(() => {
    applyTheme(theme);
  }, [theme, osDark]);

  const [loginErr, setLoginErr] = useState(() => takeSsoError());
  const [user, setUser] = useState(() => getAuthUser());
  const role = normRole(user?.role);
  const [page, setPage] = useState(pageFromHash);
  const [vmRoute, setVmRoute] = useState(() => parseVmRoute(window.location.hash));
  const vmRouteId = vmRoute ? `${vmRoute.ns}/${vmRoute.name}` : null;
  const [view, setView] = useState('list');
  const [qInput, setQInput] = useState('');
  const [q, setQ] = useState('');
  useEffect(() => {
    const t = setTimeout(() => setQ(qInput.trim()), 150);
    return () => clearTimeout(t);
  }, [qInput]);
  const [selected, setSelected] = useState(new Set());
  const [focus, setFocus] = useState(null);
  const [menu, setMenu] = useState(null);
  const [sheet, setSheet] = useState(null);
  const [justCreated, setJustCreated] = useState(null);
  const [sheetMode, setSheetMode] = useState('console');
  const [showInsp, setShowInsp] = useState(false);
  const [palette, setPalette] = useState(false);
  // A machine verb chosen in the palette ('restart web-01'), waiting for the Machines page to be showing.
  const [pendingVerb, setPendingVerb] = useState(null);
  const [initialTemplate, setInitialTemplate] = useState(null);
  // Create-form draft made from an existing machine (Duplicate), or null.
  const [duplicate, setDuplicate] = useState(null);
  const [showBell, setShowBell] = useState(false);
  const [toast, setToast] = useState(null);
  // The last server message about a machine that we know how to explain, shown on the machine itself.
  const [opError, setOpError] = useState(null);
  const noteOpError = useCallback((targets, message) => {
    if (diagnose(message)) setOpError({ ids: targets.map((t) => t.id), message });
  }, []);
  const opErrorFor = (id) => (opError?.ids.includes(id) ? opError.message : '');
  const [aiOpen, setAiOpen] = useState(false);
  const [aiSeed, setAiSeed] = useState(null);
  const back = useRef([]);
  const inspRef = useRef(null);

  const toastTimer = useRef(null);
  const showToast = useCallback((msg, err = false) => {
    setToast({ msg, err });
    clearTimeout(toastTimer.current);
    toastTimer.current = setTimeout(() => setToast(null), err ? 9000 : 4000);
  }, []);
  useEffect(() => {
    if (bootRoute) showToast(noSuchPage(bootRoute), true);
  }, [showToast]);

  const {
    data, errors, loading, loaded, lastLoaded, healthOk, notifications, refreshVisible,
    podSummary, includeCompleted, setIncludeCompleted, reload,
  } = useResources({ enabled: authed, page });
  const load = refreshVisible;
  // Machines deleted from here keep their row until the finalizer finishes; show them as Deleting… meanwhile.
  const [deleting, setDeleting] = useState(() => new Map());

  useEffect(() => {
    const out = () => {
      setUser(null);
      setLoginErr('Your session expired. Sign in again.');
      setAuthed(false);
    };
    window.addEventListener(UNAUTHORIZED_EVENT, out);
    return () => window.removeEventListener(UNAUTHORIZED_EVENT, out);
  }, []);

  useEffect(() => {
    setShowInsp(false);
    document.querySelector('.stage')?.scrollTo({ top: 0 });
  }, [page, vmRouteId]);
  // On a VM's page that machine is the selection, so actions and the console sheet apply to it.
  useEffect(() => {
    if (!vmRouteId) return;
    setFocus(vmRouteId);
    setSelected(new Set([vmRouteId]));
  }, [vmRouteId]);

  const onLogin = async (username, password) => {
    try {
      const res = await api.login(username, password);
      setLoginErr('');
      setUser({
        username,
        display_name: res.display_name || username,
        role: res.role || 'readonly',
      });
      setAuthed(true);
    } catch (e) {
      clearSession();
      setUser(null);
      setLoginErr('');
      throw e;
    }
  };

  const onLogout = () => {
    clearSession();
    setLoginErr('');
    setUser(null);
    setAuthed(false);
  };

  const vmRowsRaw = data.vms?.rows;
  useEffect(() => {
    if (!deleting.size) return undefined;
    const prune = () =>
      setDeleting((m) => {
        const present = new Set((vmRowsRaw || []).map((r) => r.id));
        const n = new Map([...m].filter(([id, t]) => present.has(id) && Date.now() - t < DELETING_TTL_MS));
        return n.size === m.size ? m : n;
      });
    prune();
    const t = setInterval(prune, 10000);
    return () => clearInterval(t);
  }, [deleting, vmRowsRaw]);
  // Power requests in flight. The ref is the source of truth so a double click is refused before a re-render.
  const [powerOps, setPowerOps] = useState(() => new Map());
  const powerRef = useRef(powerOps);
  const updateOps = useCallback((fn) => {
    powerRef.current = fn(powerRef.current);
    setPowerOps(powerRef.current);
  }, []);
  const vmsRef = useRef(data.vms);
  vmsRef.current = data.vms;
  const settleOps = useCallback(() => {
    const out = reconcileOps(powerRef.current, vmsRef.current?.rows, vmsRef.current?.fetchedAt, Date.now());
    if (out.ops === powerRef.current) return;
    updateOps(() => out.ops);
    if (out.failed.length) showToast(failureMessage(out.failed[0]), true);
    else if (out.timedOut.length) showToast(timeoutMessage(out.timedOut[0]), true);
    else if (out.reached.length === 1) showToast(`${out.reached[0].name} ${POWER_VERBS[out.reached[0].action].done}`);
    else if (out.reached.length) showToast(`${out.reached.length} machines finished`);
  }, [updateOps, showToast]);
  useEffect(settleOps, [settleOps, data.vms, powerOps]);
  const powerBusy = powerOps.size > 0 || serverBusy(data.vms?.rows);
  useEffect(() => {
    if (!powerBusy) return undefined;
    const t = setInterval(() => {
      reload('vms');
      settleOps();
    }, POWER_POLL_MS);
    return () => clearInterval(t);
  }, [powerBusy, reload, settleOps]);
  const openSaves = usePendingSaves();
  const saving = useMemo(() => savingKeys(data.snapshots?.rows, openSaves), [data.snapshots, openSaves]);
  // Whichever page asked, read the list again when a request ends, and keep reading while it says Saving.
  const askedBefore = useRef(openSaves);
  useEffect(() => {
    if (askedBefore.current === openSaves) return;
    askedBefore.current = openSaves;
    reload('snapshots');
  }, [openSaves, reload]);
  const savingListed = (data.snapshots?.rows || []).some((s) => UNFINISHED.test(s.status || ''));
  useEffect(() => {
    if (!savingListed) return undefined;
    const t = setInterval(() => reload('snapshots'), 5000);
    return () => clearInterval(t);
  }, [savingListed, reload]);
  const res = useMemo(() => {
    const d = data[page];
    if (page !== 'vms' || !d || (!deleting.size && !powerOps.size && !serverBusy(d.rows))) return d;
    const marked = d.rows.map((r) => (deleting.has(r.id) ? { ...r, status: 'Deleting…', deleting: true } : r));
    return { ...d, rows: decorateRows(marked, powerOps) };
  }, [data, page, deleting, powerOps]);
  const rows = useMemo(
    () => {
      if (!res) return [];
      if (!q) return res.rows;
      const needle = q.toLowerCase();
      return res.rows.filter((r) => haystack(r).includes(needle));
    },
    [res, q],
  );
  const focusRow = res?.rows.find((r) => r.id === focus);
  const attention = attentionItems(data);
  const alerts = attention.length + (notifications || []).filter((n) => !n.read).length;

  useEffect(() => {
    const want = vmRoute ? vmHash(vmRoute.ns, vmRoute.name, vmRoute.tab) : `#/${page}`;
    if (window.location.hash === want || sameVmRoute(parseVmRoute(window.location.hash), vmRoute)) return;
    if (window.location.hash) window.history.pushState(null, '', want);
    else window.history.replaceState(null, '', want);
  }, [page, vmRoute]);

  useEffect(() => {
    const onHash = () => {
      const lost = unknownRoute(window.location.hash);
      if (lost) showToast(noSuchPage(lost), true);
      const p = pageFromHash();
      const next = parseVmRoute(window.location.hash);
      setPage((cur) => (cur === p ? cur : p));
      setVmRoute((cur) => (sameVmRoute(cur, next) ? cur : next));
      if (next) setShowInsp(false);
      // The create form and console sheet belong to the page they were opened on, like dialogs.
      setSheet(null);
    };
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, [showToast]);

  // The panel belongs to the page it was opened on; Back, a link or the nav closes it.
  useEffect(() => setShowBell(false), [page, vmRoute]);
  // Offering New for a schedule that can never run would contradict the note above the list.
  const noSchedules = useSchedulesBlocked(page === 'schedules');

  const go = useCallback(
    (p, id) => {
      back.current.push(page);
      // A machine is opened on its own page; every other resource is selected in its list.
      const vm = p === 'vms' && id != null
        ? vmRouteFor(id, vmsRef.current?.rows?.find((r) => r.id === id)?.status)
        : null;
      setVmRoute(vm);
      setPage(p);
      setSelected(id != null ? new Set([id]) : new Set());
      setFocus(id ?? null);
      setQInput('');
      setQ('');
      if (vm) setShowInsp(false);
      else if (id != null) setTimeout(() => setShowInsp(true), 0);
    },
    [page],
  );

  const openCreate = useCallback((tpl) => {
    setInitialTemplate(typeof tpl === 'string' ? tpl : null);
    setDuplicate(null);
    setSheet('new');
  }, []);

  const createSchedule = async () => {
    const vmNames = (data.vms?.rows || []).map((v) => `${v.ns}/${v.name}`);
    const form = await askForm({
      title: 'New snapshot schedule',
      message: vmNames.length ? `Known VMs:\n${vmNames.slice(0, 12).join('\n')}` : '',
      confirmLabel: 'Create',
      fields: [
        { name: 'target', label: 'Snapshot which VM? (namespace/name)', defaultValue: vmNames[0] || '' },
        { name: 'when', label: 'When? (UTC) e.g. "daily 02:00", "every 6h", or a cron like "0 2 * * *"', defaultValue: 'daily 02:00' },
        { name: 'keep', label: 'Keep how many snapshots per VM? (0 = no count limit)', defaultValue: '7' },
        { name: 'days', label: 'Also delete snapshots older than how many days? (0 = never)', defaultValue: '0' },
      ],
    });
    if (!form) return;
    const { target, when, keep, days } = form;
    const [ns, vm] = target.includes('/') ? target.trim().split('/') : ['default', target.trim()];
    const built = createBody({ ns, vm, cadenceText: when, keep, days });
    if (built.error) {
      showToast(built.error, true);
      return;
    }
    try {
      await api.createSnapshotSchedule(built.body);
      await load();
      showToast(`Schedule for ${vm} created`);
    } catch (e) {
      showToast(e.message || String(e), true);
    }
  };

  const createBackupNow = async () => {
    const machines = data.vms?.rows || [];
    if (!machines.length) {
      showToast('There is no machine to back up.', true);
      return;
    }
    const form = await askForm({
      title: 'Back up a machine',
      message: BACKUP_NOTE,
      confirmLabel: 'Back up',
      fields: [{ name: 'target', label: 'Which machine?', options: backupChoices(machines), defaultValue: '', validate: (v) => (v ? '' : 'Choose a machine.') }],
    });
    if (!form) return;
    const { namespace, vm_name } = backupTarget(form.target);
    if (lostVm(data.vms?.rows, namespace, vm_name)) {
      showToast(cycleFirst(vm_name), true);
      return;
    }
    try {
      await api.createBackup({ vm_name, namespace });
      await load();
      showToast(`Backup of ${vm_name} requested; its status shows here`);
    } catch (e) {
      showToast(e.message || String(e), true);
    }
  };

  const onNew = () => (page === 'schedules' ? createSchedule() : page === 'backups' ? createBackupNow() : openCreate());

  const openConsole = useCallback((vm) => {
    // VNC and serial are keyboard access to the guest; the server refuses them to viewers.
    if (!canMutate(role)) {
      showToast('Your role can view machines but not open their consoles.', true);
      return;
    }
    setVmRoute(null);
    setPage('vms');
    setFocus(vm.id);
    setSelected(new Set([vm.id]));
    setSheetMode('console');
    setSheet('console');
  }, [role, showToast]);

  const onRow = (r, e) => {
    if (e.metaKey || e.ctrlKey) {
      const n = new Set(selected);
      if (n.has(r.id)) n.delete(r.id);
      else n.add(r.id);
      setSelected(n);
      setFocus(r.id);
    } else if (e.shiftKey && focus != null) {
      const ids = rows.map((x) => x.id);
      const a = ids.indexOf(focus);
      const b = ids.indexOf(r.id);
      setSelected(new Set(ids.slice(Math.min(a, b), Math.max(a, b) + 1)));
    } else {
      setSelected(new Set([r.id]));
      setFocus(r.id);
      setShowInsp(true);
    }
  };

  const deleteUpload = async (r) => {
    const prompt = r.capture
      ? deletePrompt('capture', [r], { verb: 'Remove', note: 'The capture job and what it has copied so far are discarded.' })
      : deletePrompt('upload', [r], { note: 'Catalog images that use it must be deleted first. This cannot be undone.' });
    try {
      if (!(await confirmDestroy(prompt, (d) => (r.capture ? d.deleteImageCapture(r.name) : d.deleteStoredImage(r.name))))) return;
      await load();
      showToast(r.capture ? `Removed capture ${r.name}` : `Deleted upload ${r.name}`);
    } catch (e) {
      showToast(e.message || String(e), true);
    }
  };

  const onMenu = (r, e) => {
    e.preventDefault();
    if (!selected.has(r.id)) {
      setSelected(new Set([r.id]));
      setFocus(r.id);
    }
    setMenu({ x: e.clientX, y: e.clientY });
  };

  const runPower = async (a, targets) => {
    const busy = targets.find((t) => powerRef.current.has(t.id) && !mayOvertake(a, powerRef.current.get(t.id).action));
    if (busy) {
      showToast(`${busy.name}: ${POWER_VERBS[powerRef.current.get(busy.id).action].doing} wait for it to finish`, true);
      return;
    }
    updateOps((ops) => beginOps(ops, targets, a, Date.now()));
    setOpError(null);
    showToast(targets.length === 1 ? `${ACT[a][0]} requested for ${targets[0].name}` : `${ACT[a][0]} requested for ${targets.length} machines`);
    const failed = new Map();
    const finish = (list) => {
      const bad = list.filter((t) => failed.has(t.id)).map((t) => t.id);
      const good = list.filter((t) => !failed.has(t.id)).map((t) => t.id);
      updateOps((ops) => ackOps(dropOps(ops, bad), good, Date.now()));
    };
    if (targets.length > 1 && ['start', 'stop', 'restart'].includes(a)) {
      const byNs = new Map();
      for (const t of targets) byNs.set(t.ns || 'default', [...(byNs.get(t.ns || 'default') || []), t]);
      await Promise.all([...byNs].map(async ([ns, list]) => {
        try {
          const bad = bulkFailures(await api.bulkVmAction(ns, list.map((t) => t.name), a));
          for (const f of bad) failed.set(`${ns}/${f.name}`, `${f.name}: ${f.error || 'failed'}`);
        } catch (e) {
          for (const t of list) failed.set(t.id, `${t.name}: ${e.message || e}`);
        }
        finish(list);
      }));
    } else {
      await Promise.all(targets.map(async (t) => {
        try {
          await api.vmAction(t.ns || 'default', t.name, a);
        } catch (e) {
          failed.set(t.id, targets.length === 1 ? e.message || String(e) : `${t.name}: ${e.message || e}`);
        }
        finish([t]);
      }));
    }
    if (failed.size) {
      const message = [...failed.values()].join('; ');
      showToast(message, true);
      noteOpError(targets.filter((t) => failed.has(t.id)), message);
    }
    await reload('vms');
  };

  const migrating = useRef(new Set());
  const runMigrate = async (list) => {
    const targets = list.filter((t) => !migrating.current.has(t.id));
    if (!targets.length) {
      showToast(`A migration request for ${list[0].name} is already being checked`, true);
      return;
    }
    for (const t of targets) migrating.current.add(t.id);
    try {
      await migrate(targets);
    } finally {
      for (const t of targets) migrating.current.delete(t.id);
    }
  };

  const migrate = async (targets) => {
    const nodes = await api.listNodes().then((n) => (n || []).map(mapNode)).catch(() => null);
    const reports = [];
    for (const t of targets) {
      const ns = t.ns || 'default';
      if (nodes?.length && !eligibleTargets(nodes, t.host).length) {
        reports.push({ error: true, message: noTargetMessage(t.name) });
        continue;
      }
      try {
        const started = unwrap(await api.vmAction(ns, t.name, 'migrate'));
        showToast(`Migration of ${t.name} requested; checking…`);
        reports.push(await followMigration({ vm: t.name, id: started?.migration, list: () => api.vmMigrations(ns, t.name) }));
      } catch (e) {
        reports.push({ error: true, message: `${t.name}: ${e.message || e}` });
      }
    }
    await load();
    showToast(reports.map((r) => r.message).join('; '), reports.some((r) => r.error));
  };

  /** The one-click actions Overview offers next to a problem. */
  const fixProblem = async (p) => {
    if (p.fix.action === 'failed-pods') {
      setIncludeCompleted(true);
      go('pods');
      setQInput('Failed');
      return;
    }
    if (p.fix.action === 'power-cycle') {
      if (!canMutate(role)) return;
      try {
        const done = await runRemedy({ id: 'power-cycle', ns: p.fix.ns, vm: p.name, why: 'qmp' });
        if (done === null) return;
        showToast(done);
      } catch (e) {
        showToast(e.message || String(e), true);
      }
      await reload('vms');
      return;
    }
    if (p.fix.action !== 'uncordon' || !canAct(role, 'uncordon')) return;
    if (!(await askConfirm(hostPrompt('uncordon', [{ name: p.name }])))) return;
    try {
      await api.uncordonNode(p.name);
      showToast(`${p.name} uncordoned`);
      await reload('hosts');
    } catch (e) {
      showToast(e.message || String(e), true);
    }
  };

  const act = async (a, ids = selected) => {
    if (!canAct(role, a, res)) {
      showToast(`Your ${role} role can't ${ACT[a]?.[0]?.toLowerCase() || a}`, true);
      return;
    }
    setMenu(null);
    if (a === 'console') {
      if (!focus && !(ids instanceof Set && ids.size)) {
        showToast('Select a VM first', true);
        return;
      }
      setSheetMode('console');
      setSheet('console');
      return;
    }
    if (a === 'logs') {
      const logTarget = (res?.rows || []).find((r) => ids.has(r.id)) || focusRow;
      if (!logTarget || res?.kind !== 'Pod') {
        showToast('Select a pod first', true);
        return;
      }
      setFocus(logTarget.id);
      setSheetMode('logs');
      setSheet('console');
      return;
    }

    const targets = (res?.rows || []).filter((r) => ids.has(r.id));
    if (!targets.length) {
      showToast('Select an item first', true);
      return;
    }
    if (a === 'duplicate') {
      if (targets.length !== 1) {
        showToast('Pick one machine to duplicate', true);
        return;
      }
      const draft = duplicateDraft(targets[0], data.templates.rows, SIZE_PRESETS);
      setInitialTemplate(draft.template || null);
      setDuplicate({ draft, note: duplicateNote(targets[0].name, draft) });
      setSheet('new');
      return;
    }

    const blocked = controlBlock(res?.kind, a, targets, data.vms?.rows) || savingBlock(res?.kind, a, targets, saving);
    if (blocked) {
      showToast(blocked, true);
      return;
    }

    if (page === 'vms' && POWER_VERBS[a]) {
      const prompt = powerPrompt(a, targets);
      if (prompt && !(await askConfirm({ ...prompt, danger: true }))) return;
      return void (await runPower(a, targets));
    }
    // Set when a step has already said what happened, so the closing toast does not talk over it.
    let reported = false;

    try {
      if (page === 'vms' && a === 'migrate') return void (await runMigrate(targets));
      if (a === 'delete') {
        let noted = false;
        const plan = deletePlan(page, targets, { onNote: (n) => { noted = true; showToast(n); } });
        if (!plan || plan.error) {
          showToast(plan?.error || `delete on ${page}: no API for this action`, true);
          return;
        }
        const stopInstead = { chosen: false };
        const ask = page === 'vms' ? offerStop(askConfirm, stopInstead) : askConfirm;
        if (!(await confirmDestroy(plan, plan.run, { ask }))) {
          if (stopInstead.chosen) await runPower('stop', targets);
          return;
        }
        if (page === 'vms') {
          setDeleting((m) => {
            const n = new Map(m);
            for (const t of targets) n.set(t.id, Date.now());
            return n;
          });
          updateOps((ops) => dropOps(ops, targets.map((t) => t.id)));
        }
        setSelected(new Set());
        setFocus(null);
        setVmRoute(null);
        await load();
        if (page === 'vms') showToast(targets.length === 1 ? `Deleting ${targets[0].name}…` : `Deleting ${targets.length} machines…`);
        else if (page === 'migrations') showToast('Cancellation requested');
        else if (!noted) showToast('Delete · done');
        return;
      }
      if (page === 'vms') {
        for (const t of targets) {
          const ns = t.ns || 'default';
          if (a === 'snapshot') {
            try {
              const r = await api.createSnapshot(ns, t.name);
              showToast(unwrap(r)?.message || `Snapshot of ${t.name} requested`);
              reported = true;
            } catch (e) {
              const f = snapshotFailure(e);
              if (!f.blocking) throw e;
              // Never a silent no-op: say why it cannot be taken and what to do.
              await notice({ title: f.title, message: f.message, confirmLabel: 'OK' });
              return;
            }
          }
          else if (a === 'clone') {
            const name = await askText({
              title: `Clone ${t.name}`,
              message: `Creates a new machine with the same settings and boot image as ${ns}/${t.name}. Nothing written to its disk is copied, and machines that boot from volumes cannot be cloned.\n\nName for the new machine:`,
              defaultValue: `${t.name}-clone`,
              confirmLabel: 'Clone',
            });
            if (!name) return;
            await api.cloneVm(ns, t.name, name.trim());
            showToast(`Created ${name.trim()} from the settings of ${t.name}`);
            reported = true;
          }
          else if (a === 'fork') {
            const why = forkDisabledReason(t);
            if (why) {
              showToast(why, true);
              return;
            }
            const raw = await askText({
              title: 'Fork VM',
              message: `Fork ${ns}/${t.name} into how many live copies? (1-10)\n\nEach copy keeps the running processes and memory of the parent (Kairon + FluxVM only).`,
              defaultValue: '2',
              confirmLabel: 'Fork',
            });
            if (!raw) return;
            const count = Number.parseInt(raw, 10);
            if (!Number.isInteger(count) || count < 1) {
              showToast('Enter a whole number of copies', true);
              return;
            }
            await api.forkVm(ns, t.name, count);
            showToast(`Forking ${t.name} into ${count} live cop${count === 1 ? 'y' : 'ies'}`);
            return;
          }
          else if (a === 'capture') {
            const image = await askText({
              title: 'Capture golden image',
              message: `Capture ${ns}/${t.name} as a golden image named:\n\nThe guest keeps running; filesystems are frozen briefly when its agent answers.`,
              defaultValue: `${t.name}-gold-v1`,
              confirmLabel: 'Capture',
            });
            if (!image) return;
            await api.captureVm(ns, t.name, { name: image.trim(), os: /windows/i.test(t.os || '') ? 'windows' : 'linux' });
            showToast(`Capturing ${t.name} as ${image.trim()} — progress under Images → Uploads`);
            return;
          }
          else if (a === 'eject') {
            const drives = t.cdroms || [];
            if (!drives.length) {
              showToast(`${t.name} has no install media to eject`, true);
              reported = true;
              continue;
            }
            const cdrom = drives.length === 1
              ? ((await askConfirm({
                  title: 'Eject install media',
                  message: `Eject install media "${drives[0]}" from ${ns}/${t.name}?\n\nA running guest loses the disc now; the VM can live-migrate once no media is left.`,
                  confirmLabel: 'Eject',
                })) ? drives[0] : null)
              : await askText({
                  title: 'Eject install media',
                  message: `Eject which drive from ${ns}/${t.name}? (${drives.join(', ')})`,
                  defaultValue: drives[0],
                  confirmLabel: 'Eject',
                });
            if (!cdrom) return;
            await api.ejectCdrom(ns, t.name, cdrom.trim());
          }
          else {
            showToast(`Unsupported VM action: ${a}`, true);
            return;
          }
        }
      } else if (page === 'hosts') {
        if (a === 'reboot') {
          const ok = await confirmDestroy(hostPrompt('reboot', targets), async (d) => {
            for (const t of targets) await d.rebootNode(t.name);
          });
          if (!ok) return;
        } else {
          if ((a === 'cordon' || a === 'uncordon') && !(await askConfirm({ ...hostPrompt(a, targets), danger: a === 'cordon' }))) return;
          for (const t of targets) {
            if (a === 'cordon') await api.cordonNode(t.name);
            else if (a === 'uncordon') await api.uncordonNode(t.name);
            else {
              showToast(`Unsupported host action: ${a}`, true);
              return;
            }
          }
        }
      } else if (page === 'snapshots') {
        for (const t of targets) {
          const ns = t.ns || 'default';
          if (a === 'restore') {
            if (!canRestore(t)) {
              showToast(`${t.name} is ${t.status}${t.reason ? `: ${t.reason}` : ''}; only a Ready snapshot can be restored.`, true);
              return;
            }
            const plan = restorePlan(t);
            let newName;
            if (plan.askName) {
              const v = await askText({ title: plan.title, message: `${plan.message}\n\nName for the new machine:`, defaultValue: plan.defaultName, confirmLabel: plan.confirmLabel });
              if (!v) return;
              if (!validMachineName(v.trim())) {
                showToast('Use 1-63 lowercase letters, digits or dashes for the machine name.', true);
                return;
              }
              newName = v.trim();
            } else if (!(await askConfirm({ title: plan.title, message: `${plan.message}\n\n${plan.hint}`, confirmLabel: plan.confirmLabel, danger: plan.danger }))) {
              return;
            }
            const r = unwrap(await api.restoreSnapshot(ns, t.name, newName));
            showToast(r?.message || `Restore of ${t.name} started`);
            reported = true;
          } else {
            showToast(`Unsupported snapshot action: ${a}`, true);
            return;
          }
        }
      } else if (page === 'backups') {
        if (a === 'restore') {
          const plan = backupRestorePlan(targets, data.vms?.rows || []);
          if (plan.error) {
            showToast(plan.error, true);
            return;
          }
          const ok = await confirmDestroy(plan, async (d) => {
            for (const t of targets) await d.restoreBackup(t.name || t.id, t.ns);
          });
          if (!ok) return;
        } else if (a === 'run') {
          const busy = targets.find((t) => backupActionBlock('run', t));
          if (busy) {
            showToast(`${busy.name}: ${backupActionBlock('run', busy)}.`, true);
            return;
          }
          for (const t of targets) {
            const vmName = t.vm && t.vm !== '—' ? t.vm : t.name;
            await api.createBackup({ vm_name: vmName, namespace: t.ns });
          }
        } else {
          showToast(`Unsupported backup action: ${a}`, true);
          return;
        }
      } else if (page === 'pvcs') {
        for (const t of targets) {
          if (a === 'resize') {
            const cur = String(t.size || '10Gi');
            const m = cur.match(/([\d.]+)\s*(Gi|G|Mi|Ti)?/i);
            const n = m ? parseFloat(m[1]) : 10;
            const unit = m?.[2] || 'Gi';
            const sug = `${Math.ceil(n * 1.5)}${unit.startsWith('G') || unit.startsWith('g') ? 'Gi' : unit}`;
            const next = await askText({ title: 'Resize disk', message: `New size for ${t.name}`, defaultValue: sug, confirmLabel: 'Resize' });
            if (!next) return;
            await api.resizePvc(t.ns || 'default', t.name, next.trim());
          } else {
            showToast(`Unsupported storage action: ${a}`, true);
            return;
          }
        }
      } else if (page === 'images') {
        showToast(targets.every((t) => t.catalog) ? `${targets[0].name} is already in the catalog` : `Unsupported image action: ${a}`, true);
        return;
      } else if (page === 'templates') {
        for (const t of targets) {
          if (a === 'clone') {
            const name = `${t.name}-${Date.now().toString(36).slice(-4)}`;
            await api.createVm({ name, template: t.name, namespace: 'default', start: false });
            showToast(`Created ${name}, stopped`);
            reported = true;
          } else {
            showToast(`Unsupported template action: ${a}`, true);
            return;
          }
        }
      } else if (page === 'machinesets') {
        for (const t of targets) {
          if (a !== 'scaleup' && a !== 'scaledown') {
            showToast(`Unsupported machine set action: ${a}`, true);
            return;
          }
          const next = Math.max(0, t.replicas + (a === 'scaleup' ? 1 : -1));
          if (a === 'scaledown' && t.replicas > 0 && !(await askConfirm({ title: `Scale ${t.name} down to ${next}?`, message: 'The set deletes one of its machines to match, and that machine’s disk goes with it.', confirmLabel: 'Scale down', danger: true }))) return;
          await api.scaleMachineSet(t.ns, t.name, next);
          showToast(`${t.name}: ${next} replica${next === 1 ? '' : 's'} requested`);
          reported = true;
        }
      } else if (page === 'workloads' || page === 'pods' || page === 'containers') {
        const ran = [];
        for (const t of targets) {
          const step = (page === 'pods' ? podStep : page === 'containers' ? containerStep : workloadStep)(a, t);
          if (!step || step.error) {
            showToast(step?.error || `Unsupported ${page} action: ${a}`, true);
            return;
          }
          if (step.confirm && (await askConfirm(stepQuestion(step, api))) !== true) return;
          const r = await step.run(api);
          const shown = r?.command || r?.data?.command;
          if (shown) {
            ran.push(shown);
            showCommand(ran.length > 1 ? `${ACT[a]?.[0] || a}: ${ran.length} items` : `${ACT[a]?.[0] || a} ${t.ns}/${t.name}`, mergeShown(ran));
          }
          showToast(step.done(r));
          reported = true;
        }
      } else if (page === 'alerts') {
        for (const t of targets) {
          if (a === 'resolve') await api.resolveAlert(t.id);
          else {
            showToast(`Unsupported alert action: ${a}`, true);
            return;
          }
        }
      } else if (page === 'soc') {
        for (const t of targets) {
          if (a === 'ack') await api.ackSocDetection(t.id);
          else {
            showToast(`Unsupported SOC action: ${a}`, true);
            return;
          }
        }
      } else if (page === 'atlas') {
        showToast('Use the Atlas snapshot actions below the table, or “Atlas Ceph snap” on a machine’s Ops tab', true);
        return;
      } else if (page === 'schedules') {
        const sched = scheduleAction(a);
        if (!sched) {
          showToast(`Unsupported schedule action: ${a}`, true);
          return;
        }
        for (const t of targets) await api.snapshotScheduleAction(t.ns, t.name, sched);
      } else if (page === 'orphans') {
        if (a !== 'reclaim') {
          showToast(`Unsupported volume action: ${a}`, true);
          return;
        }
        if (user?.role !== 'admin') {
          showToast('Reclaiming volumes needs an admin account', true);
          return;
        }
        for (const ns of new Set(targets.map((t) => t.ns))) {
          const preview = await api.previewOrphanReclaim({ namespace: ns });
          const names = (preview.candidates || preview.orphans || []).map((o) => o.name);
          if (!names.length) {
            showToast(`Nothing to reclaim in ${ns}`);
            continue;
          }
          const ok = await confirmDestroy(
            {
              title: `Reclaim ${names.length} volume(s)?`,
              message:
                `Dry run: reclaiming ${ns} would permanently delete ${names.length} volume(s):\n\n${names.join('\n')}\n\n` +
                'No machine references these claims and no pod mounts them. A stopped workload may still need them. Delete them?',
              confirmLabel: 'Delete',
            },
            (d) => d.reclaimOrphans({ namespace: ns }),
          );
          if (!ok) return;
        }
      } else {
        showToast(`${a} on ${page}: no API for this action`, true);
        return;
      }
      await load();
      if (!reported) showToast(DONE_MESSAGE[a] || `${ACT[a]?.[0] || a} · done`);
    } catch (e) {
      showToast(e.message || String(e), true);
      if (page === 'vms') noteOpError((res?.rows || []).filter((r) => ids.has(r.id)), e.message || String(e));
      // Part of a batch may have gone through before the failure.
      await load();
    }
  };

  const create = async ({
    name, template, cls, size, url, sha256, format, cidr, cpus, memory, instanceType,
    boot, catalogImage, iso, diskSize, sshKey, cloudConfig, mode, file, imgKind, os, onProgress,
  }) => {
    try {
      const kind = (res || data.vms).kind;
      if (kind === 'VirtualMachine') {
        const body = buildCreateBody({
          name, template, size, instanceType, cpus, memory, boot, catalogImage, iso, diskSize, sshKey, cloudConfig,
        });
        const created = await api.createVm(body);
        setSheet(null);
        await load();
        const hint = sshForwardHint(created);
        showToast(hint ? `Created ${name} · ${hint}` : `Created ${name}`);
        setJustCreated({ name, namespace: 'default', started: (created?.data ?? created)?.started !== false, result: created, template });
      } else if (kind === 'PersistentVolumeClaim') {
        await api.createPvc({
          name,
          namespace: 'default',
          size: String(size || '10Gi').replace(/\s+/g, ''),
          storage_class: cls || undefined,
        });
        setSheet(null);
        await load();
        showToast(`Created PVC ${name}`);
      } else if (kind === 'Image' && mode === 'upload') {
        const catalogName = name.toLowerCase().replace(/[^a-z0-9.-]/g, '-').replace(/^[-.]+|[-.]+$/g, '');
        const ext = (file.name.match(/\.([a-z0-9]+)$/i)?.[1] || '').toLowerCase();
        const storeName = `${catalogName}.${ext || 'img'}`;
        const isIso = imgKind === 'iso';
        await api.uploadImage(storeName, file, { format: isIso ? 'iso' : undefined, onProgress });
        await api.publishMachineImage({
          name: catalogName,
          from_store: storeName,
          kind: imgKind,
          os: os || undefined,
          display_name: name,
        });
        setSheet(null);
        await load();
        showToast(`Uploaded ${file.name} as ${isIso ? 'install media' : 'a boot image'} "${catalogName}"`);
      } else if (kind === 'Image') {
        await api.importVm({
          name: name.toLowerCase().replace(/[^a-z0-9-]/g, '-'),
          namespace: 'default',
          image_url: url.trim(),
          sha256: sha256.trim(),
          format,
          source: { tool: 'console' },
        });
        setSheet(null);
        await load();
        showToast(`Importing ${name}: the node downloads the disk, then boots it`);
      } else if (kind === 'Network') {
        await api.createNad({
          name,
          namespace: 'default',
          cidr: cidr || undefined,
        });
        setSheet(null);
        await load();
        showToast(`Created network ${name}`);
      } else {
        showToast(`Create ${kind}: not supported`, true);
      }
    } catch (e) {
      showToast(e.message || String(e), true);
    }
  };

  useEffect(() => {
    const k = (e) => {
      const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName || '');
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'j') {
        e.preventDefault();
        setAiOpen((o) => !o);
        return;
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPalette((p) => !p);
        return;
      }
      if (e.key === '/' && !typing) {
        e.preventDefault();
        setPalette(true);
        return;
      }
      if (e.key === 'Escape') {
        setAiOpen(false);
        setMenu(null);
        setSheet(null);
        setShowBell(false);
        setShowInsp(false);
      }
      if ((e.metaKey || e.ctrlKey) && e.key === 'n' && res && canMutate(role)) {
        e.preventDefault();
        setSheet('new');
      }
      if ((e.metaKey || e.ctrlKey) && e.altKey && e.key === 'i') {
        e.preventDefault();
        setShowInsp((s) => !s);
      }
      const inTable = document.activeElement === document.body || !!document.activeElement?.closest('.table-card');
      if ((e.metaKey || e.ctrlKey) && e.key === 'a' && res && !vmRoute && !typing && inTable) {
        e.preventDefault();
        setSelected(new Set(rows.map((r) => r.id)));
      }
    };
    const c = () => {
      setMenu(null);
      setShowBell(false);
    };
    window.addEventListener('keydown', k);
    window.addEventListener('click', c);
    return () => {
      window.removeEventListener('keydown', k);
      window.removeEventListener('click', c);
    };
  }, [rows, res, role, vmRoute]);

  useFocusTrap(inspRef, !!(showInsp && focusRow));

  // Runs a palette verb through the same act() as the Machines page buttons, so the role check, busy
  // checks and confirmations are the same. The palette only chooses; it never calls the API.
  useEffect(() => {
    if (!pendingVerb || page !== 'vms') return;
    const next = resolvePendingVerb(pendingVerb, res?.rows, Date.now());
    if (next.step === 'wait') return;
    setPendingVerb(null);
    if (next.step === 'drop') showToast(`${pendingVerb.name} is not in the list any more`, true);
    else act(pendingVerb.verb, new Set([next.row.id]));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingVerb, page, res]);

  if (setupPending) {
    return (
      <SetupWizard
        onFinished={(hash) => {
          if (hash) window.location.hash = hash;
          window.location.reload();
        }}
      />
    );
  }

  if (!authed) {
    return <Login onSubmit={onLogin} error={loginErr} />;
  }

  const powerLocked = (a) => page === 'vms' && !!POWER_VERBS[a]
    && [...selected].some((id) => powerOps.has(id) && !mayOvertake(a, powerOps.get(id).action));
  const tone = TONE_BY_PAGE[page] || 'sky';
  const canCreate = canMutate(role) && !noSchedules && !!(res?.canCreate || (!res && page === 'mission'));
  const sheetTarget = sheetMode === 'logs' ? focusRow : focusRow?.name ? focusRow : null;
  const warnRows = res ? warnCount(res.rows) : 0;
  const okRows = res ? res.rows.filter((r) => OK_STATUSES.includes(r.status)).length : 0;
  const atlasOff = page === 'atlas' && data.atlas?.meta?.configured === false;
  const askAi = (question) => {
    setAiSeed(question || null);
    setAiOpen(true);
  };
  const askAboutVm = (row) => askAi(`Check ${row.ns || 'default'}/${row.name}: is anything wrong with it, and is it sized right?`);
  const aiContext = {
    page,
    ...(page === 'vms' && focusRow ? { namespace: focusRow.ns || 'default', vm_name: focusRow.name } : {}),
  };
  const metrics = pageMetrics(page, res?.rows || [], { okRows, warnRows, podSummary, includeCompleted, meta: res?.meta });

  return (
    <RoleContext.Provider value={role}>
    <VmRowsContext.Provider value={data.vms?.rows}>
    <SavingContext.Provider value={saving}>
    <div className="vy" data-theme={shownTheme}>
      <DialogProvider />
      {toast && (
        <div className={`toast ${toast.err ? 'err' : ''}`}>
          {toast.msg}
          {toast.err && (
            <button
              type="button"
              className="toast-ai"
              onClick={() => {
                setToast(null);
                askAi(`This error appeared in the console: "${toast.msg}". What does it mean and how do I fix it?`);
              }}
            >
              <Sparkles size={12} /> Ask AI
            </button>
          )}
        </div>
      )}

      <GlobalNav
        page={page}
        go={go}
        data={data}
        theme={theme}
        onToggleTheme={cycleTheme}
        onSetTheme={setTheme}
        onSearch={() => setPalette(true)}
        onAi={() => setAiOpen((o) => !o)}
        onBell={() =>
          setShowBell((b) => {
            const next = !b;
            if (next && notifications.length) {
              const ids = notifications.map((n) => n.id).filter(Boolean);
              if (ids.length) api.markNotificationsRead(ids).catch(() => {});
            }
            return next;
          })
        }
        alerts={alerts}
        healthOk={healthOk}
        loading={loading && !lastLoaded}
        canCreate={canCreate}
        onCreate={() => {
          if (!res) setPage('vms');
          onNew();
        }}
        user={user}
        onLogout={onLogout}
      />

      {showBell && (
        <div className="bell-panel" onClick={(e) => e.stopPropagation()}>
          <BellList
            attention={attention}
            notifications={notifications}
            onOpen={(page, id) => {
              setShowBell(false);
              go(page, id);
            }}
          />
        </div>
      )}

      <main className="stage" data-tone={tone} data-page={page}>
        <Suspense fallback={<div className="empty"><div><b>Loading…</b></div></div>}>
        {page === 'mission' ? (
          <Mission data={data} role={role} onFix={fixProblem} go={go} onCreate={openCreate} onConsole={openConsole} healthOk={healthOk} podSummary={podSummary} loaded={loaded('vms') && loaded('hosts')} loadError={errors.vms || errors.hosts} />
        ) : page === 'enterprise' ? (
          <EnterprisePage user={user} />
        ) : page === 'settings' ? (
          <SettingsPage theme={theme} setTheme={setTheme} showToast={showToast} />
        ) : page === 'monitoring' ? (
          <MonitoringPage />
        ) : page === 'topology' ? (
          <TopologyPage />
        ) : page === 'dr' ? (
          <DrPage showToast={showToast} />
        ) : page === 'netra' ? (
          <NetraPage />
        ) : page === 'paqtra' ? (
          <PaqtraPage />
        ) : page === 'netaccess' ? (
          <NetworkAccessPage />
        ) : page === 'maintenance' ? (
          <MaintenancePage user={user} showToast={showToast} />
        ) : page === 'failover' ? (
          <FailoverPage />
        ) : page === 'timeline' ? (
          <TimelinePage />
        ) : page === 'fencing' ? (
          <NodeFencingPage role={role} onToast={showToast} />
        ) : page === 'remediation' ? (
          <RemediationPage role={role} onToast={showToast} />
        ) : page === 'protectionreport' ? (
          <ProtectionReportPage />
        ) : page === 'drplans' ? (
          <DrPlansPage role={role} onToast={showToast} />
        ) : page === 'patchcenter' ? (
          <PatchCenterPage role={role} onToast={showToast} />
        ) : page === 'changes' ? (
          <ChangeApprovalsPage role={role} me={user?.username} onToast={showToast} />
        ) : page === 'mwindows' ? (
          <MaintenanceWindowsPage role={role} onToast={showToast} />
        ) : page === 'apps' ? (
          <AppsPage role={role} onToast={showToast} />
        ) : page === 'contentlibrary' ? (
          <ContentLibraryPage role={role} onToast={showToast} />
        ) : page === 'compliancefw' ? (
          <ComplianceFrameworksPage role={role} onToast={showToast} />
        ) : page === 'sla' ? (
          <SlaPage role={role} onToast={showToast} />
        ) : page === 'statuspage' ? (
          <StatusPageEditor role={role} onToast={showToast} />
        ) : page === 'gryvia' ? (
          <GryviaPage />
        ) : AI_PAGE_COMPONENTS[page] ? (
          (() => {
            const Page = AI_PAGE_COMPONENTS[page];
            return <Page key={page} user={user} showToast={showToast} onAsk={() => askAi()} />;
          })()
        ) : INSIGHTS[page] ? (
          (() => {
            const Page = INSIGHTS[page];
            return <Page key={page} user={user} showToast={showToast} />;
          })()
        ) : page === 'console' ? (
          <ConsoleHub
            vms={data.vms.rows}
            loaded={loaded('vms')}
            loadError={errors.vms}
            onCreate={() => {
              setPage('vms');
              openCreate();
            }}
            onOpen={openConsole}
          />
        ) : page === 'vms' && vmRoute ? (
          <VmPage
            key={vmRouteId}
            route={vmRoute}
            res={res}
            row={res.rows.find((r) => r.id === vmRouteId)}
            role={role}
            loaded={loaded('vms')}
            loadError={errors.vms}
            onRetry={() => load()}
            onTab={(tab) => {
              const next = { ...vmRoute, tab };
              // Tabs replace the history entry, so Back leaves the machine instead of walking its tabs.
              window.history.replaceState(null, '', vmHash(next.ns, next.name, tab));
              setVmRoute(next);
            }}
            onAct={(a) => {
              setFocus(vmRouteId);
              act(a, new Set([vmRouteId]));
            }}
            onAskAi={askAboutVm}
            onOpsDone={(l) => {
              showToast(`${l} · done`);
              load();
            }}
            opError={opErrorFor(vmRouteId)}
            onChanged={() => { setOpError(null); load(); }}
          />
        ) : res ? (
          <div className="res-page">
            <ListToolbar
              title={pageLabel(page)}
              Icon={res.I}
              search={`Search ${res.l.toLowerCase()}`}
              query={qInput}
              onQuery={(v) => { setQInput(v); if (!v) setQ(''); }}
              view={view}
              onView={setView}
              extra={page === 'pods' && (
                <button
                  className="btn sm secondary"
                  aria-pressed={includeCompleted}
                  onClick={() => setIncludeCompleted(!includeCompleted)}
                  title="Completed and failed pods are hidden by default"
                >
                  {includeCompleted ? 'Hide completed' : 'Include completed'}
                </button>
              )}
              onRefresh={() => load()}
              busy={loading}
              onNew={canMutate(role) && res.canCreate && !noSchedules ? onNew : undefined}
            />

            <div className="list">
              <ListSummary
                blurb={pageBlurb(page)}
                metrics={atlasOff ? [] : metrics}
                loaded={loaded(page)}
                query={atlasOff ? '' : q}
                matches={rows.length}
              />

              {errors[page] && (
                <div className="load-error" role="alert">
                  <span>
                    <b>Couldn’t {rows.length ? 'refresh' : 'load'} {res.l.toLowerCase()}.</b> {errors[page]}
                  </span>
                  <button className="btn sm secondary" onClick={() => load()}>
                    <RefreshCw size={12} />
                    Retry
                  </button>
                </div>
              )}

              {page === 'incidents' && <InvestigationStrip onOpen={() => go('investigations')} />}
              {page === 'snapshots' && (
                <div className="page-snap-banner">
                  <SnapshotBanner />
                </div>
              )}
              {page === 'backups' && (
                <BackupSchedules role={role} machines={(data.vms?.rows || []).map((v) => `${v.ns}/${v.name}`)} onToast={showToast} />
              )}
              {page === 'schedules' && (
                <PowerSchedules role={role} machines={(data.vms?.rows || []).map((v) => `${v.ns}/${v.name}`)} onToast={showToast} />
              )}
              {page === 'schedules' && (
                <div className="page-snap-banner">
                  <ScheduleNote />
                </div>
              )}

              {atlasOff && <SetupSteps name="atlas" />}
              {page === 'findings' && loaded(page) && scanNotice(res?.meta?.scan) && (
                <div className="snap-banner warn" role="status">
                  <p>{scanNotice(res?.meta?.scan)}</p>
                </div>
              )}

              {rows.length === 0 ? (
                errors[page] && !loaded(page) ? null : (
                  <ListEmpty
                    tone={tone}
                    title={!loaded(page) ? 'Loading…' : q ? 'Nothing matches.' : atlasOff ? 'Atlas isn’t connected.' : page === 'findings' ? emptyFindingsTitle(res.meta?.scan) : res.empty || `No ${res.l.toLowerCase()} yet.`}
                    hint={emptyHint({
                      loaded: loaded(page), query: q, atlasOff, page, includeCompleted,
                      own: res.emptyHint, canNew: canMutate(role) && !!res.canCreate && !noSchedules,
                    })}
                  />
                )
              ) : view === 'grid' ? (
                <div className="grid">
                  {rows.map((r) => (
                    <button
                      key={r.id}
                      className="gcard"
                      aria-selected={selected.has(r.id)}
                      onClick={(e) => onRow(r, e)}
                      onContextMenu={(e) => onMenu(r, e)}
                    >
                      <div className="gcard-top">
                        {page === 'vms' || page === 'templates' ? (
                          <OsBadge name={page === 'templates' ? r.name : r.os} size={36} />
                        ) : (
                          res.I && (
                            <span className="gcard-ico">
                              <res.I size={18} />
                            </span>
                          )
                        )}
                        {r.status && <Status s={r.status} />}
                        {controlFlag(r) && <span className="st-flag">{controlFlag(r)}</span>}
                      </div>
                      <b>{r.name}</b>
                      <div className="m" title={cardMeta(res.cols, r).full}>
                        {cardMeta(res.cols, r).text}
                      </div>
                    </button>
                  ))}
                </div>
              ) : (
                <div className="table-card">
                  <Table
                    key={page}
                    cols={res.cols}
                    rows={rows}
                    selected={selected}
                    focus={focus}
                    onRow={onRow}
                    onMenu={onMenu}
                    {...(res.chrono ? { initialSort: null } : {})}
                  />
                </div>
              )}

              {page === 'images' && <ImportsPanel onChanged={() => load()} />}
              {page === 'templates' && <InstanceTypesPanel />}
              {page === 'atlas' && !atlasOff && <AtlasSnapshotsPanel onChanged={() => load()} />}
              {page === 'alerts' && <NotificationTest />}
              {page === 'balancer' && <Balancer role={role} onToast={showToast} onChanged={() => load()} />}
              {page === 'autoscaler' && <Autoscaler role={role} onToast={showToast} onChanged={() => load()} />}

              {page === 'leases' && <Leases role={role} onToast={showToast} onChanged={() => load()} />}
              {page === 'mhealth' && <MachineHealth />}
              {page === 'mgroups' && <MachineGroups role={role} onToast={showToast} onChanged={() => load()} />}
              {page === 'restore' && <GuidedRestore role={role} onToast={showToast} onChanged={() => load()} />}
              {page === 'discovery' && <Discovery role={role} onToast={showToast} onChanged={() => load()} />}
              {page === 'batchmigration' && <BatchMigration role={role} onToast={showToast} onChanged={() => load()} />}
              {page === 'channels' && <Channels role={role} onToast={showToast} onChanged={() => load()} />}

              {page === 'pvcs' && res.meta?.roots?.length > 0 && (
                <>
                  <div className="sect">
                    <h2>Machine root disks</h2>
                    <small>{res.meta.roots.length}</small>
                  </div>
                  <p>A root disk belongs to its machine and is not a volume claim, so it is listed here and is resized or removed with the machine.</p>
                  <div className="table-card">
                    <Table cols={RES_META.pvcs.rootCols} rows={res.meta.roots} />
                  </div>
                </>
              )}

              {res.extra && !atlasOff && (
                <>
                  <div className="sect">
                    <h2>{res.extra.title}</h2>
                    <small>{res.extra.rows.length}</small>
                    <div className="r">
                      <button className="btn sm secondary" onClick={() => load()}>
                        <RefreshCw size={12} />
                        Refresh
                      </button>
                      <button className="btn sm secondary" onClick={() => downloadCsv(`${page}-extra.csv`, res.extra.cols, res.extra.rows)}>
                        <Download size={12} />
                        CSV
                      </button>
                    </div>
                  </div>
                  {page === 'images' && res.extra.rows.some((r) => r.capture && /^Failed/.test(r.cls)) && (
                    <p>A failed capture published nothing. An administrator can delete its row here, then use “Capture image” on the machine to try again.</p>
                  )}
                  <div className="table-card">
                    <Table
                      cols={res.extra.cols}
                      rows={res.extra.rows}
                      rowAction={page === 'images' && role === 'admin' && res.extra.rows.some((r) => r.stored || r.capture) ? { label: 'Delete', onClick: deleteUpload } : undefined}
                    />
                  </div>
                </>
              )}
            </div>

            {selected.size > 1 && res.acts?.length > 0 && (
              <div className="bulk">
                <b>{selected.size} selected</b>
                {res.acts
                  .filter((a) => a !== 'console' && a !== 'logs' && canAct(role, a, res))
                  .map((a) => {
                    const [l, I] = ACT[a] || [a, Activity];
                    return (
                      <button key={a} className="tb" disabled={powerLocked(a)} onClick={() => act(a)}>
                        <I size={13} />
                        {l}
                      </button>
                    );
                  })}
                <button className="tb" onClick={() => setSelected(new Set())} aria-label="Clear selection">
                  <X size={14} />
                </button>
              </div>
            )}
          </div>
        ) : null}
        </Suspense>
      </main>

      {res && !(page === 'vms' && vmRoute) && (
        <>
          <div className={`insp-scrim${showInsp && focusRow ? ' on' : ''}`} onClick={() => setShowInsp(false)} />
          <div
            ref={inspRef}
            className={`insp-slide${showInsp && focusRow ? ' open' : ''}`}
            role="dialog"
            aria-modal={showInsp && focusRow ? 'true' : undefined}
            aria-hidden={showInsp && focusRow ? undefined : 'true'}
            {...(showInsp && focusRow ? {} : { inert: '' })}
            aria-label={focusRow ? `${focusRow.name} details` : 'Details'}
            tabIndex={-1}
          >
            <button className="insp-close tb" onClick={() => setShowInsp(false)} aria-label="Close details">
              <X size={15} />
            </button>
            <Inspector
              role={role}
              res={res}
              row={focusRow}
              hide={false}
              onAct={(a) => act(a, new Set([focus].filter(Boolean)))}
              onAskAi={res.kind === 'VirtualMachine' ? askAboutVm : undefined}
              vms={data.vms?.rows}
              opError={opErrorFor(focus)}
              onChanged={(message, action) => {
                setOpError(null);
                // A deleted record can stay listed while its finalizers run: do not leave its buttons on.
                if (action?.id === 'delete-record') {
                  setFocus(null);
                  setSelected(new Set());
                  showToast(message);
                }
                load();
              }}
              onOpsDone={(l) => {
                showToast(`${l} · done`);
                load();
              }}
            />
          </div>
        </>
      )}

      {justCreated && (
        <ConnectDialog
          created={justCreated}
          templates={data.templates.rows}
          template={justCreated.template}
          onOpenConsole={canMutate(role) ? () => { openConsole({ id: `${justCreated.namespace}/${justCreated.name}`, name: justCreated.name }); setJustCreated(null); } : undefined}
          onClose={() => setJustCreated(null)}
        />
      )}
      {sheet === 'console' && sheetTarget && (
        <ConsoleSheet vm={sheetTarget} mode={sheetMode} onClose={() => setSheet(null)} />
      )}
      {sheet === 'new' && page !== 'backups' && canMutate(role) && (res || data.vms)?.canCreate && (
        <NewSheet
          res={res?.canCreate ? res : data.vms}
          templates={data.templates.rows}
          storageClasses={data.pvcs.extra?.rows || []}
          initialTemplate={initialTemplate}
          duplicate={duplicate}
          onClose={() => setSheet(null)}
          onCreate={create}
          user={user}
        />
      )}

      <Assistant
        open={aiOpen}
        onClose={() => setAiOpen(false)}
        context={aiContext}
        user={user}
        seed={aiSeed}
        onSeedUsed={() => setAiSeed(null)}
      />

      <CommandPalette
        open={palette}
        onAsk={(q) => {
          setPalette(false);
          askAi(q);
        }}
        onClose={() => setPalette(false)}
        data={data}
        go={go}
        theme={theme}
        onToggleTheme={cycleTheme}
        onSetTheme={setTheme}
        onCreate={() => {
          setPage('vms');
          openCreate();
        }}
        onConsole={openConsole}
        role={role}
        onVerb={(verb, row) => {
          setPendingVerb({ verb, id: row.id, name: row.name, at: Date.now() });
          go('vms');
          setSelected(new Set([row.id]));
          setFocus(row.id);
        }}
      />

      {menu && res && (
        <div className="menu" style={{ left: menu.x, top: menu.y }} onClick={(e) => e.stopPropagation()}>
          {(res.kind === 'Workload' ? visibleWorkloadActs(res.acts || [], focusRow) : res.kind === 'Container' ? visibleContainerActs(res.acts || [], focusRow) : res.acts || [])
            .filter((a) => a !== 'delete' && canAct(role, a, res))
            .map((a) => {
              const [l, I] = ACT[a] || [a, Activity];
              return (
                <button key={a} disabled={powerLocked(a)} onClick={() => act(a)}>
                  <I size={14} />
                  {l}
                </button>
              );
            })}
          {page === 'vms' && focus != null && (
            <button
              onClick={() => {
                setMenu(null);
                go('vms', focus);
              }}
            >
              <ChevronRight size={14} />
              Open
            </button>
          )}
          <button
            onClick={() => {
              setMenu(null);
              setShowInsp(true);
            }}
          >
            <Info size={14} />
            Get info
          </button>
          {(res.acts || []).includes('delete') && canAct(role, 'delete', res) && (
            <>
              <hr />
              <button className="danger" onClick={() => act('delete')}>
                <Trash2 size={14} />
                Delete
              </button>
            </>
          )}
        </div>
      )}
    </div>
    </SavingContext.Provider></VmRowsContext.Provider></RoleContext.Provider>
  );
}
