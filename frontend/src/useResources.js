import { useCallback, useEffect, useRef, useState } from 'react';
import { withVmCounts } from './maintenance.js';
import {
  api, getToken,
  mapVm, mapNode, mapPod, mapPvc, mapClass, fillPools, rootDiskRows,
  mapSnapshot, mapBackup, mapNetwork, mapTemplate,
  mapGpu, mapAlert, mapSoc, mapAtlasVol, mapAtlasSnap, mapMigration, mapMachineSet,
  mapCatalogTemplate, mapMachineImage, mapStoredImage, mapCapture,
  mapRecommendation, mapClusterEvent, newestFirst, mapIncident, mapAudit, mapFinding,
  mapOperator, mapHelmRelease, mapQuota, mapCustomResource, mapWorkload, mapContainer,
  mapOrphan, mapSchedule, mapNetworkPolicy, mapIngress,
} from './api.js';
import { emptyData, RES_META } from './resources.js';
import { mapChannel } from './channels.js';
import { mapBalancerNode } from './balancer.js';
import { mapPolicy } from './autoscaler.js';

import { mapLease, mapHealth } from './leases.js';
import { mapGroup } from './machineGroups.js';
import { mapBatch } from './batchMigration.js';
import { mapSource } from './discovery.js';
import { mapRun } from './guidedRestore.js';

export const REFRESH_MS = 30_000;

/** Resources Mission Control and the nav counts need first. */
export const CORE_KEYS = ['vms', 'hosts', 'pvcs', 'alerts', 'templates'];

/**
 * Loaded only while their own page is open: pods can be megabytes, and the
 * operations/platform lists would add a dozen requests to every background refresh.
 */
const LAZY_KEYS = new Set([
  'pods', 'recommendations', 'events', 'incidents', 'findings', 'audit',
  'operators', 'helm', 'quotas', 'crds', 'workloads', 'containers', 'orphans', 'schedules', 'netpols', 'channels', 'balancer', 'autoscaler', 'leases', 'mhealth',
  'operators', 'helm', 'quotas', 'crds', 'workloads', 'orphans', 'schedules', 'netpols', 'channels', 'mgroups',
  'operators', 'helm', 'quotas', 'crds', 'workloads', 'orphans', 'schedules', 'netpols', 'channels', 'batchmigration', 'discovery',
  'restore',
]);

const VEYRON_CR_KINDS = ['veyronvms', 'blueprints', 'policies', 'insights', 'actions'];

const pods = { includeCompleted: false };

const UPLOAD_COLS = [
  ['name', 'Name'],
  ['cls', 'Format', 'm'],
  ['prov', 'Digest', 'm'],
  ['total', 'Size', 'n'],
];

async function extraRows(key, fetchRows, mapFn) {
  try {
    return { title: RES_META[key].extraTitle, cols: RES_META[key].extraCols, rows: ((await fetchRows()) || []).map(mapFn) };
  } catch {
    return { title: RES_META[key].extraTitle, cols: RES_META[key].extraCols, rows: [] };
  }
}

const mapProfile = (p, i) => ({
  id: p.name || `p-${i}`,
  name: p.name || `profile-${i}`,
  os: p.family || p.description || '—',
  cpu: p.cpu ?? p.cpus ?? '—',
  ram: p.memory || p.ram || '—',
});

/** key -> async () => ({ rows, extra? }) */
export const LOADERS = {
  vms: async () => ({ rows: ((await api.listVms('all')) || []).map(mapVm) }),
  hosts: async () => {
    const [nodes, vms] = await Promise.all([api.listNodes(), api.listVms().catch(() => [])]);
    return { rows: withVmCounts((nodes || []).map(mapNode), vms) };
  },
  gpus: async () => {
    const d = await api.listGpus();
    const list = Array.isArray(d?.nodes) ? d.nodes : Array.isArray(d) ? d : [];
    return { rows: list.map(mapGpu) };
  },
  pods: async () => ({ rows: ((await api.listPods('all', { active: !pods.includeCompleted })) || []).map(mapPod) }),
  pvcs: async () => {
    const [raw, extra, vms] = await Promise.all([
      api.listPvcs('all'),
      extraRows('pvcs', () => api.listStorageClasses(), mapClass),
      api.listVms('all').catch(() => []),
    ]);
    const rows = (raw || []).map(mapPvc);
    return { rows, extra: { ...extra, rows: fillPools(extra.rows, rows) }, meta: { roots: rootDiskRows((vms || []).map(mapVm)) } };
  },
  snapshots: async () => ({ rows: ((await api.listSnapshots()) || []).map(mapSnapshot) }),
  backups: async () => ({ rows: ((await api.listBackups()) || []).map(mapBackup) }),
  images: async () => {
    const [catalog, store, captures] = await Promise.all([
      api.listMachineImages(),
      api.listImageStore().catch(() => []),
      api.listImageCaptures().catch(() => []),
    ]);
    const pending = (captures || []).filter((c) => c.phase !== 'Succeeded').map(mapCapture);
    return {
      rows: (catalog || []).map((m, i) => mapMachineImage(m, i, store || [])),
      extra: { title: 'Uploads', cols: UPLOAD_COLS, rows: [...pending, ...(store || []).map(mapStoredImage)] },
    };
  },
  networks: async () => ({ rows: ((await api.listNads('all')) || []).map(mapNetwork) }),
  templates: async () => {
    const catalogP = api.listCatalogTemplates().catch(() => null);
    const builtinP = api.listTemplates().catch(() => null);
    const extraP = extraRows('templates', () => api.listCatalogProfiles(), mapProfile);
    const [catalog, builtin] = await Promise.all([catalogP, builtinP]);
    const sizing = Object.fromEntries((builtin || []).map((t) => [t.name, t]));
    const raw = catalog?.length ? catalog : builtin;
    const rows = (raw || []).map((t, i) =>
      t.family != null || t.tags != null ? mapCatalogTemplate(t, i, sizing) : mapTemplate(t, i),
    );
    // The cluster's custom templates always show, marked custom, even when the CRD catalog is listed.
    if (raw === catalog) rows.push(...(builtin || []).filter((t) => t.custom).map((t, i) => mapTemplate(t, rows.length + i)));
    // The catalog files are regenerated at release time, so a built-in template added since then (a new distribution
    // release) is missing from a cluster's catalog. It still shows, from the built-in list.
    if (raw === catalog) {
      const listed = new Set(rows.map((r) => r.name));
      const added = (builtin || []).filter((t) => !t.custom && !listed.has(t.name)).map((t, i) => mapTemplate(t, rows.length + i));
      if (added.length) {
        // Keep the list in name order (how the catalog and the built-ins come), with custom templates last.
        const ordered = [...rows.filter((r) => !r.custom), ...added].sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
        rows.splice(0, rows.length, ...ordered, ...rows.filter((r) => r.custom));
      }
    }
    return { rows, extra: await extraP };
  },
  // MachineMigrations across all namespaces.
  migrations: async () => {
    const raw = await api.listMigrations().catch((e) => {
      if (e?.status === 501) return [];
      throw e;
    });
    return { rows: (raw || []).map(mapMigration) };
  },
  restore: async () => ({ rows: ((await api.listRestoreRuns()) || []).map(mapRun) }),
  discovery: async () => ({ rows: ((await api.listDiscoverySources()) || []).map(mapSource) }),
  batchmigration: async () => ({ rows: ((await api.listBatchMigrations()) || []).map(mapBatch) }),
  // Kairon MachineSets across all namespaces; a cluster without the CRD just has none.
  machinesets: async () => {
    const raw = await api.listMachineSets().catch((e) => {
      if (e?.status === 501) return [];
      throw e;
    });
    return { rows: (raw || []).map(mapMachineSet) };
  },
  alerts: async () => ({ rows: ((await api.listAlerts()) || []).map(mapAlert) }),
  // Admin only: a role without access gets an empty list, and the page says so.
  channels: async () => ({
    rows: ((await api.listChannels().catch((e) => {
      if (e?.status === 403) return [];
      throw e;
    })) || []).map(mapChannel),
  }),
  balancer: async () => ({ rows: ((await api.balancerStatus()).nodes || []).map(mapBalancerNode) }),
  autoscaler: async () => ({ rows: ((await api.listAutoscalerPolicies()) || []).map(mapPolicy) }),

  leases: async () => ({ rows: (((await api.listLeases()) || {}).leases || []).map(mapLease) }),
  mhealth: async () => ({ rows: (((await api.getMachineHealth()) || {}).machines || []).map(mapHealth) }),
  mgroups: async () => ({ rows: (((await api.listMachineGroups()) || {}).groups || []).map(mapGroup) }),
  soc: async () => ({ rows: ((await api.listSocDetections()) || []).map(mapSoc) }),
  atlas: async () => {
    const status = await api.atlasStatus().catch(() => null);
    if (status && status.configured === false) return { rows: [], meta: { configured: false } };
    const [rows, extra] = await Promise.all([
      api.listAtlasVolumes(),
      extraRows('atlas', () => api.listAtlasSnapshots(), mapAtlasSnap),
    ]);
    return { rows: (rows || []).map(mapAtlasVol), extra, meta: { configured: true } };
  },
  recommendations: async () => ({ rows: (await api.listRecommendations()).map(mapRecommendation) }),
  events: async () => ({ rows: newestFirst((await api.recentEvents()).map(mapClusterEvent)) }),
  incidents: async () => {
    const d = await api.incidents();
    return {
      rows: (d.events || []).map(mapIncident),
      meta: { open: d.open_incidents ?? 0, critical: d.critical ?? 0, resolved24h: d.resolved_last_24h ?? 0 },
    };
  },
  findings: async () => {
    const [{ findings, scan }, posture] = await Promise.all([api.securityFindings(), api.securityPosture().catch(() => null)]);
    return {
      rows: findings.map(mapFinding),
      meta: { scan, score: posture?.overall_score, risk: posture?.risk_level, scope: posture?.score_scope },
    };
  },
  audit: async () => ({ rows: (await api.auditTrail()).map(mapAudit) }),
  operators: async () => ({ rows: (await api.listOperators()).map(mapOperator) }),
  helm: async () => ({ rows: (await api.listHelmReleases()).map(mapHelmRelease) }),
  quotas: async () => {
    const [rows, extra] = await Promise.all([
      api.listQuotas(),
      extraRows('quotas', () => api.listNamespaces(), (n, i) => {
        const name = typeof n === 'string' ? n : n?.name || `ns-${i}`;
        return { id: name, name };
      }),
    ]);
    // Projects without a quota still get a row, so one can be created from the Inspector.
    const mapped = rows.map(mapQuota);
    // A MachineQuota is not edited here, so it does not stop a ResourceQuota being created.
    const have = new Set(mapped.filter((r) => r.source !== 'MachineQuota').map((r) => r.ns));
    const bare = (extra?.rows || [])
      .map((e) => e.name)
      .filter((n) => n && !have.has(n) && !n.startsWith('kube-'))
      .map((n) => ({ id: `${n}/-`, name: '(no quota)', ns: n, cpu: '—', memory: '—', vms: '—', source: '—', enforcement: '—', hard: {}, used: {}, tenant: false, noQuota: true }));
    return { rows: [...mapped, ...bare], extra };
  },
  crds: async () => {
    const [rows, extra] = await Promise.all([
      api.listCustomResources(),
      extraRows(
        'crds',
        async () =>
          Promise.all(
            VEYRON_CR_KINDS.map(async (k) => ({ k, items: await api.listVeyronCrs(k).catch(() => null) })),
          ),
        ({ k, items }) => ({ id: k, name: k, count: items == null ? '—' : items.length }),
      ),
    ]);
    return { rows: rows.map(mapCustomResource), extra };
  },
  containers: async () => ({ rows: ((await api.listContainers())?.items || []).map(mapContainer) }),
  workloads: async () => ({ rows: (await api.listWorkloads()).map(mapWorkload) }),
  orphans: async () => ({ rows: (await api.storageOrphans()).map(mapOrphan) }),
  schedules: async () => ({ rows: (await api.listSnapshotSchedules()).map(mapSchedule) }),
  netpols: async () => {
    const [rows, extra] = await Promise.all([
      api.networkPolicies(),
      extraRows('netpols', () => api.listIngresses(), mapIngress),
    ]);
    return { rows: rows.map(mapNetworkPolicy), extra };
  },
};

export const ALL_KEYS = Object.keys(LOADERS);
const BACKGROUND_KEYS = ALL_KEYS.filter((k) => !LAZY_KEYS.has(k));

/**
 * Progressive resource loading: every resource renders as soon as its own request
 * finishes, failures keep the previous rows and are reported in `errors`, and the
 * core set plus the current page refresh every REFRESH_MS while the tab is visible.
 */
export function useResources({ enabled, page }) {
  const [data, setData] = useState(emptyData);
  const [errors, setErrors] = useState({});
  const [pending, setPending] = useState(0);
  const [healthOk, setHealthOk] = useState(true);
  const [podSummary, setPodSummary] = useState(null);
  const [includeCompleted, setIncludeCompletedState] = useState(false);
  const healthMisses = useRef(0);
  const [notifications, setNotifications] = useState([]);
  const [lastLoaded, setLastLoaded] = useState(0);
  const loadedAt = useRef({});
  const inFlight = useRef(new Set());

  const loadKey = useCallback(async (key) => {
    const loader = LOADERS[key];
    if (!loader || inFlight.current.has(key) || !getToken()) return;
    inFlight.current.add(key);
    setPending((n) => n + 1);
    // When the request went out: callers waiting for a change ignore lists older than their request.
    const fetchedAt = Date.now();
    try {
      const { rows, extra, meta } = await loader();
      setData((prev) => ({ ...prev, [key]: { ...prev[key], rows, fetchedAt, ...(extra ? { extra } : {}), ...(meta ? { meta } : {}) } }));
      setErrors((prev) => {
        if (!(key in prev)) return prev;
        const next = { ...prev };
        delete next[key];
        return next;
      });
      loadedAt.current[key] = Date.now();
      setLastLoaded(Date.now());
    } catch (e) {
      console.warn(key, e);
      setErrors((prev) => ({ ...prev, [key]: e.message || String(e) }));
    } finally {
      inFlight.current.delete(key);
      setPending((n) => n - 1);
    }
  }, []);

  const pageRef = useRef(page);
  pageRef.current = page;
  const refresh = useCallback(
    (keys = LAZY_KEYS.has(pageRef.current) ? [...BACKGROUND_KEYS, pageRef.current] : BACKGROUND_KEYS) => {
      if (!getToken()) return Promise.resolve();
      return Promise.all([
        ...keys.map(loadKey),
        api
          .health()
          .then(() => {
            healthMisses.current = 0;
            setHealthOk(true);
          })
          .catch(() => {
            healthMisses.current += 1;
            if (healthMisses.current >= 2) setHealthOk(false);
          }),
        api.podSummary().then(setPodSummary).catch(() => {}),
        api.listNotifications().then(setNotifications).catch(() => {}),
      ]);
    },
    [loadKey],
  );

  const visibleKeys = useCallback(() => {
    const keys = new Set(CORE_KEYS);
    if (LOADERS[pageRef.current]) keys.add(pageRef.current);
    return [...keys];
  }, []);

  useEffect(() => {
    if (!enabled) {
      setData(emptyData());
      setErrors({});
      loadedAt.current = {};
      return undefined;
    }
    let cancelled = false;
    refresh(visibleKeys()).then(() => {
      if (!cancelled) refresh(BACKGROUND_KEYS.filter((k) => !visibleKeys().includes(k)));
    });
    const tick = () => {
      if (document.visibilityState === 'visible') refresh(visibleKeys());
    };
    const id = setInterval(tick, REFRESH_MS);
    document.addEventListener('visibilitychange', tick);
    return () => {
      cancelled = true;
      clearInterval(id);
      document.removeEventListener('visibilitychange', tick);
    };
  }, [enabled, refresh, visibleKeys]);

  useEffect(() => {
    if (!enabled || !LOADERS[page]) return;
    if (Date.now() - (loadedAt.current[page] || 0) > REFRESH_MS) loadKey(page);
  }, [enabled, page, loadKey]);

  const setIncludeCompleted = useCallback(
    (v) => {
      pods.includeCompleted = v;
      setIncludeCompletedState(v);
      loadKey('pods');
    },
    [loadKey],
  );

  return {
    data,
    podSummary,
    reload: loadKey,
    includeCompleted,
    setIncludeCompleted,
    errors,
    loading: pending > 0,
    loaded: (key) => !!loadedAt.current[key],
    lastLoaded,
    healthOk,
    notifications,
    setNotifications,
    refresh,
    refreshVisible: () => refresh(visibleKeys()),
  };
}
