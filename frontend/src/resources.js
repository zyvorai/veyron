import {
  Monitor, Server, Disc3, Hexagon, Package, HardDrive, Camera, Archive, Network,
  Cpu, Bell, Shield, Database, ArrowLeftRight, Activity, Map, Cloud, Radar, Waypoints,
  Lightbulb, ListTree, Siren, ShieldAlert, ScrollText, Boxes, Ship, Gauge, Puzzle, Layers,
  Unlink, CalendarClock, Route, Wallet, Target, ClipboardCheck, Crosshair, Users,
  GitBranch, Globe, HeartPulse, Shuffle, Sparkles, ClipboardList, SearchCheck, Container, BrainCircuit,
  ShieldCheck, Wrench,
} from 'lucide-react';

/** Schema only — rows come from the API. */
export const RES_META = {
  vms: {
    l: 'Machines',
    empty: 'No machines yet.',
    I: Monitor,
    kind: 'VirtualMachine',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['cpu', 'vCPU', 'n'],
      ['ram', 'Memory', 'n', ' GiB'],
      ['disk', 'Disk', 'n', ' GiB'],
      ['host', 'Node', 'm'],
      ['ip', 'Address', 'm'],
      ['age', 'Age', 'n'],
    ],
    insp: [
      ['Guest OS', 'os'],
      ['Node', 'host'],
      ['Address', 'ip'],
      ['Disk size', 'diskSize'],
      ['Disk source', 'diskSrc'],
      ['Age', 'age'],
      ['Namespace', 'ns'],
    ],
    spark: true,
    acts: ['start', 'stop', 'restart', 'pause', 'unpause', 'migrate', 'console', 'snapshot', 'clone', 'fork', 'capture', 'eject', 'delete'],
    canCreate: true,
  },
  hosts: {
    l: 'Nodes',
    empty: 'No nodes reported.',
    I: Server,
    kind: 'Host',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['cpu', 'CPU', 'meter'],
      ['mem', 'Memory', 'meter'],
      ['vms', 'VMs', 'n'],
      ['kernel', 'Kernel', 'm'],
      ['age', 'Age', 'n'],
    ],
    insp: [
      ['Kernel', 'kernel'],
      ['Cores', 'cores'],
      ['Memory', 'memTotal'],
      ['VMs', 'vms'],
      ['Age', 'age'],
    ],
    acts: ['cordon', 'uncordon', 'reboot'],
  },
  gpus: {
    l: 'GPUs',
    empty: 'No GPUs advertised.',
    I: Cpu,
    kind: 'GPU',
    cols: [
      ['name', 'Node'],
      ['status', 'Status', 'st'],
      ['product', 'Product', 'm'],
      ['count', 'Alloc', 'n'],
      ['kind', 'Type', 'm'],
      ['memory', 'Memory', 'm'],
    ],
    insp: [
      ['Product', 'product'],
      ['Type', 'kind'],
      ['GPU Operator workload', 'workload'],
      ['Resources', 'resources'],
      ['Memory', 'memory'],
      ['Allocatable', 'count'],
    ],
    acts: [],
  },
  images: {
    l: 'Images and ISOs',
    empty: 'No images yet.',
    I: Disc3,
    kind: 'Image',
    cols: [
      ['name', 'Name'],
      ['type', 'Type'],
      ['size', 'Size', 'n'],
      ['os', 'OS'],
      ['age', 'Added', 'n'],
    ],
    insp: [
      ['Type', 'type'],
      ['Size', 'size'],
      ['OS', 'os'],
      ['Source', 'src'],
      ['Namespace', 'ns'],
    ],
    acts: ['publish', 'delete'],
    adminActs: ['delete'],
    canCreate: true,
    extraTitle: 'DataSources',
    extraCols: [
      ['name', 'Name'],
      ['cls', 'Namespace', 'm'],
      ['prov', 'Source', 'm'],
      ['total', 'Size', 'n'],
    ],
  },
  pods: {
    l: 'Pods',
    empty: 'No active pods.',
    I: Hexagon,
    kind: 'Pod',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['ns', 'Namespace', 'm'],
      ['ready', 'Ready', 'n'],
      ['restarts', 'Restarts', 'n'],
      ['node', 'Node', 'm'],
      ['age', 'Age', 'n'],
    ],
    insp: [
      ['Namespace', 'ns'],
      ['Node', 'node'],
      ['Image', 'image'],
      ['Restarts', 'restarts'],
    ],
    acts: ['logs', 'delete'],
  },
  templates: {
    l: 'Template Foundry',
    empty: 'No templates found.',
    I: Package,
    kind: 'Template',
    cols: [
      ['name', 'Name'],
      ['os', 'OS'],
      ['cpu', 'vCPU', 'n'],
      ['ram', 'Memory', 'n', ' GiB'],
      ['disk', 'Disk', 'n', ' GiB'],
      ['uses', 'Used by', 'n'],
    ],
    insp: [
      ['OS', 'os'],
      ['Cloud-init', 'ci'],
      ['Used by', 'uses'],
      ['Tags', 'tags'],
    ],
    acts: ['clone', 'delete'],
    extraTitle: 'VMProfiles',
    extraCols: [
      ['name', 'Name'],
      ['os', 'Family', 'm'],
      ['cpu', 'vCPU', 'n'],
      ['ram', 'Memory', 'n'],
    ],
  },
  migrations: {
    l: 'Migrations',
    empty: 'No migrations in flight.',
    I: ArrowLeftRight,
    kind: 'Migration',
    cols: [
      ['name', 'ID'],
      ['status', 'Status', 'st'],
      ['vm', 'VM', 'm'],
      ['source', 'Source', 'm'],
      ['target', 'Target', 'm'],
      ['progress', 'Progress', 'n'],
      ['age', 'Started', 'n'],
    ],
    insp: [
      ['Reason', 'reason'],
      ['VM', 'vm'],
      ['Source', 'source'],
      ['Target', 'target'],
      ['Type', 'type'],
      ['Progress', 'progress'],
    ],
    acts: ['delete'],
  },
  machinesets: {
    l: 'Machine sets',
    empty: 'No machine sets yet.',
    emptyHint: 'Create one with kubectl or kaironctl; this page lists them and changes their size.',
    I: Layers,
    kind: 'MachineSet',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['ns', 'Namespace', 'm'],
      ['replicas', 'Replicas', 'n'],
      ['ready', 'Ready', 'n'],
      ['strategy', 'Strategy', 'm'],
      ['age', 'Created', 'n'],
    ],
    insp: [
      ['Replicas', 'replicas'],
      ['Ready', 'ready'],
      ['Updated', 'updated'],
      ['Strategy', 'strategy'],
      ['Message', 'reason'],
    ],
    acts: ['scaleup', 'scaledown'],
  },
  pvcs: {
    l: 'Volumes',
    empty: 'No volumes yet.',
    I: HardDrive,
    kind: 'PersistentVolumeClaim',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['ns', 'Namespace', 'm'],
      ['cls', 'Class', 'm'],
      ['size', 'Size', 'n'],
      ['used', 'Used', 'meter'],
      ['access', 'Access', 'm'],
    ],
    insp: [
      ['Namespace', 'ns'],
      ['Class', 'cls'],
      ['Volume', 'vol'],
      ['Access', 'access'],
      ['Size', 'size'],
    ],
    acts: ['resize', 'delete'],
    canCreate: true,
    extraTitle: 'Storage pools',
    // Total and Volumes are counted from the volume claims in the class; Used is not measured.
    extraCols: [
      ['name', 'Name'],
      ['cls', 'Class', 'm'],
      ['prov', 'Provisioner', 'm'],
      ['total', 'Provisioned', 'n'],
      ['used', 'Used', 'm'],
      ['vols', 'Volumes', 'n'],
    ],
    rootCols: [
      ['name', 'Name'],
      ['ns', 'Namespace', 'm'],
      ['size', 'Size', 'n'],
      ['status', 'Machine state', 'st'],
    ],
  },
  snapshots: {
    l: 'Snapshots',
    empty: 'No snapshots yet.',
    I: Camera,
    kind: 'Snapshot',
    cols: [
      ['name', 'Name'],
      ['vm', 'Machine', 'm'],
      ['type', 'Type'],
      ['size', 'Size', 'n'],
      ['age', 'Taken', 'n'],
      ['status', 'Status', 'st'],
    ],
    insp: [
      ['Machine', 'vm'],
      ['Type', 'type'],
      ['Size', 'size'],
      ['Taken', 'age'],
      ['Reason', 'reason'],
    ],
    acts: ['restore', 'delete'],
  },
  backups: {
    l: 'Backups',
    empty: 'No backups yet.',
    canCreate: true,
    I: Archive,
    kind: 'Backup',
    cols: [
      ['name', 'Name'],
      ['target', 'Machine', 'm'],
      ['age', 'Created', 'n'],
      ['status', 'Status', 'st'],
    ],
    insp: [
      ['Machine', 'target'],
      ['Stored on', 'storedOn'],
      ['Created', 'age'],
      ['Size', 'size'],
      ['Consistency', 'consistency'],
      ['Status message', 'reason'],
    ],
    acts: ['run', 'restore', 'delete'],
  },
  atlas: {
    l: 'Atlas',
    empty: 'No Atlas volumes yet.',
    I: Database,
    kind: 'AtlasVolume',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['ns', 'Namespace', 'm'],
      ['size', 'Size', 'n'],
      ['backend', 'Backend', 'm'],
      ['pvc', 'PVC', 'm'],
    ],
    insp: [
      ['Namespace', 'ns'],
      ['Backend', 'backend'],
      ['PVC', 'pvc'],
      ['Size', 'size'],
    ],
    acts: [],
    extraTitle: 'Atlas snapshots',
    extraCols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['volume', 'Volume', 'm'],
      ['size', 'Size', 'n'],
      ['age', 'Taken', 'n'],
    ],
  },
  networks: {
    l: 'Networks',
    empty: 'No extra networks.',
    I: Network,
    kind: 'Network',
    cols: [
      ['name', 'Name'],
      ['type', 'Type'],
      ['cidr', 'CIDR', 'm'],
      ['vlan', 'VLAN', 'n'],
      ['attached', 'Attached', 'n'],
      ['status', 'Status', 'st'],
    ],
    insp: [
      ['Type', 'type'],
      ['CIDR', 'cidr'],
      ['VLAN', 'vlan'],
      ['Gateway', 'gw'],
      ['Namespace', 'ns'],
    ],
    acts: ['delete'],
    canCreate: true,
  },
  alerts: {
    l: 'Alerts',
    empty: 'Nothing is firing.',
    I: Bell,
    kind: 'Alert',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['about', 'About', 'm'],
      ['severity', 'Severity', 'm'],
      ['message', 'Message', 'm'],
      ['source', 'Source', 'm'],
      ['age', 'Fired', 'n'],
    ],
    insp: [
      ['About', 'about'],
      ['Severity', 'severity'],
      ['Message', 'message'],
      ['Source', 'source'],
      ['Fired', 'firedAt'],
    ],
    acts: ['resolve'],
  },
  soc: {
    l: 'Security',
    empty: 'No detections.',
    I: Shield,
    kind: 'Detection',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['severity', 'Severity', 'm'],
      ['message', 'Message', 'm'],
      ['source', 'Source', 'm'],
      ['age', 'Seen', 'n'],
    ],
    insp: [
      ['Severity', 'severity'],
      ['Message', 'message'],
      ['Source', 'source'],
      ['Seen', 'age'],
    ],
    acts: ['ack'],
  },
  recommendations: {
    l: 'Recommendations',
    empty: 'Nothing to recommend.',
    I: Lightbulb,
    kind: 'Recommendation',
    cols: [
      ['name', 'Recommendation'],
      ['status', 'Priority', 'st'],
      ['category', 'Category', 'm'],
      ['resource', 'Resource', 'm'],
      ['effort', 'Effort', 'm'],
    ],
    insp: [
      ['Details', 'description'],
      ['Resource', 'resource'],
      ['Impact', 'impact'],
      ['Effort', 'effort'],
    ],
    acts: [],
  },
  events: {
    l: 'Events',
    chrono: true,
    empty: 'No recent cluster events.',
    I: ListTree,
    kind: 'Event',
    cols: [
      ['name', 'Object'],
      ['status', 'Type', 'st'],
      ['reason', 'Reason', 'm'],
      ['ns', 'Namespace', 'm'],
      ['message', 'Message', 'm'],
      ['age', 'When', 'n'],
    ],
    insp: [
      ['Reason', 'reason'],
      ['Namespace', 'ns'],
      ['Message', 'message'],
      ['Time', 'at'],
    ],
    acts: [],
  },
  incidents: {
    l: 'Incidents',
    chrono: true,
    empty: 'No incidents. Everything is within target.',
    I: Siren,
    kind: 'Incident',
    cols: [
      ['name', 'Incident'],
      ['status', 'Severity', 'st'],
      ['kind', 'Kind', 'm'],
      ['vm', 'VM', 'm'],
      ['ns', 'Namespace', 'm'],
      ['age', 'When', 'n'],
    ],
    insp: [
      ['Details', 'description'],
      ['Kind', 'kind'],
      ['VM', 'vm'],
      ['Namespace', 'ns'],
      ['Time', 'at'],
    ],
    acts: [],
  },
  findings: {
    l: 'Security findings',
    I: ShieldAlert,
    kind: 'Finding',
    cols: [
      ['name', 'Finding'],
      ['status', 'Severity', 'st'],
      ['category', 'Category', 'm'],
      ['resource', 'Resource', 'm'],
    ],
    insp: [
      ['Details', 'description'],
      ['Fix', 'recommendation'],
      ['Resource', 'resource'],
      ['Category', 'category'],
    ],
    acts: [],
  },
  audit: {
    l: 'Audit log',
    chrono: true,
    empty: 'No changes recorded yet.',
    I: ScrollText,
    kind: 'Audit entry',
    cols: [
      ['name', 'Resource'],
      ['status', 'Outcome', 'st'],
      ['action', 'Action', 'm'],
      ['user', 'Actor', 'm'],
      ['type', 'Kind', 'm'],
      ['ns', 'Namespace', 'm'],
      ['age', 'When', 'n'],
    ],
    insp: [
      ['Details', 'details'],
      ['Actor', 'user'],
      ['Action', 'action'],
      ['Kind', 'type'],
      ['Namespace', 'ns'],
      ['Time', 'at'],
    ],
    acts: [],
  },
  operators: {
    l: 'Operators',
    empty: 'No operators found.',
    I: Boxes,
    kind: 'Operator',
    cols: [
      ['name', 'Operator'],
      ['status', 'Status', 'st'],
      ['ns', 'Namespace', 'm'],
      ['version', 'Version', 'm'],
      ['managed', 'Manages', 'n'],
    ],
    insp: [
      ['Namespace', 'ns'],
      ['Version', 'version'],
      ['Manages', 'managedList'],
    ],
    acts: [],
  },
  helm: {
    l: 'Helm releases',
    empty: 'No Helm releases installed.',
    I: Ship,
    kind: 'Release',
    cols: [
      ['name', 'Release'],
      ['status', 'Status', 'st'],
      ['ns', 'Namespace', 'm'],
      ['chart', 'Chart', 'm'],
      ['app', 'App version', 'm'],
      ['revision', 'Revision', 'n'],
      ['age', 'Updated', 'n'],
    ],
    insp: [
      ['Namespace', 'ns'],
      ['Chart', 'chart'],
      ['App version', 'app'],
      ['Revision', 'revision'],
    ],
    acts: [],
  },
  balancer: {
    l: 'Balancer',
    empty: 'No nodes found.',
    I: Shuffle,
    kind: 'Node',
    cols: [
      ['name', 'Node'],
      ['status', 'Status', 'st'],
      ['machines', 'Machines', 'n'],
      ['cpu', 'CPU', 'm'],
      ['mem', 'Memory', 'm'],
      ['load', 'Load', 'n'],
    ],
    insp: [
      ['Machines', 'machines'],
      ['CPU', 'cpu'],
      ['Memory', 'mem'],
      ['CPU basis', 'basis'],
      ['Note', 'note'],
    ],
    acts: [],
  },
  autoscaler: {
    l: 'VM autoscaler',
    empty: 'No autoscaler policies.',
    emptyHint: 'A policy scales a machine set between bounds, or hot-adds CPU and memory to one machine.',
    I: Gauge,
    kind: 'Policy',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['target', 'Target', 'm'],
      ['bounds', 'Bounds', 'm'],
      ['signals', 'Signals', 'm'],
    ],
    insp: [
      ['Target', 'target'],
      ['Bounds', 'bounds'],
      ['Signals', 'signals'],
    ],
    acts: [],
  },
  channels: {
    l: 'Notification channels',
    empty: 'No notification channels. Alerts are shown here and in the console only.',
    I: Bell,
    kind: 'Channel',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['kind', 'Kind', 'm'],
      ['minSeverity', 'Sends', 'm'],
      ['target', 'Target', 'm'],
      ['last', 'Last delivery', 'm'],
    ],
    insp: [
      ['Kind', 'kind'],
      ['Sends', 'minSeverity'],
      ['Target', 'target'],
      ['Last delivery', 'last'],
      ['Error', 'error'],
    ],
    acts: [],
  },
  quotas: {
    l: 'Namespaces and quotas',
    empty: 'No resource quotas set.',
    I: Gauge,
    kind: 'Quota',
    cols: [
      ['name', 'Quota'],
      ['ns', 'Namespace', 'm'],
      ['cpu', 'CPU used / limit', 'm'],
      ['memory', 'Memory used / limit', 'm'],
      ['vms', 'VMs used / limit', 'n'],
      ['source', 'Kind', 'm'],
      ['enforcement', 'Enforced', 'm'],
    ],
    insp: [
      ['Namespace', 'ns'],
      ['CPU', 'cpu'],
      ['Memory', 'memory'],
      ['VMs', 'vms'],
      ['Kind', 'source'],
      ['Enforced', 'enforcement'],
    ],
    extraTitle: 'Namespaces',
    extraCols: [['name', 'Namespace']],
    acts: [],
  },
  crds: {
    l: 'Custom resources',
    empty: 'No custom resource definitions.',
    I: Puzzle,
    kind: 'CRD',
    cols: [
      ['name', 'Kind'],
      ['group', 'Group', 'm'],
      ['version', 'Version', 'm'],
      ['scope', 'Scope', 'm'],
      ['count', 'Instances', 'n'],
    ],
    insp: [
      ['CRD', 'crd'],
      ['Group', 'group'],
      ['Version', 'version'],
      ['Scope', 'scope'],
      ['Instances', 'count'],
    ],
    extraTitle: 'Veyron resources',
    extraCols: [
      ['name', 'Kind'],
      ['count', 'Instances', 'n'],
    ],
    acts: [],
  },
  workloads: {
    l: 'Workloads',
    empty: 'No workloads.',
    I: Layers,
    kind: 'Workload',
    cols: [
      ['name', 'Name'],
      ['status', 'Status', 'st'],
      ['type', 'Kind', 'm'],
      ['ns', 'Namespace', 'm'],
      ['ready', 'Ready', 'n'],
      ['cpu', 'CPU request', 'm'],
      ['memory', 'Memory request', 'm'],
    ],
    insp: [
      ['Kind', 'type'],
      ['Namespace', 'ns'],
      ['Ready', 'ready'],
      ['CPU request', 'cpu'],
      ['Memory request', 'memory'],
    ],
    acts: [],
  },
  orphans: {
    l: 'Orphan volumes',
    empty: 'No orphaned volumes. Every claim is in use.',
    I: Unlink,
    kind: 'Volume',
    cols: [
      ['name', 'Claim'],
      ['status', 'Status', 'st'],
      ['ns', 'Namespace', 'm'],
      ['sc', 'Class', 'm'],
      ['size', 'Size', 'n'],
    ],
    insp: [
      ['Namespace', 'ns'],
      ['Class', 'sc'],
      ['Size', 'size'],
    ],
    acts: ['reclaim'],
  },
  schedules: {
    l: 'Snapshot schedules',
    empty: 'No snapshot schedules.',
    I: CalendarClock,
    kind: 'Schedule',
    cols: [
      ['name', 'Schedule'],
      ['status', 'Status', 'st'],
      ['vm', 'VM', 'm'],
      ['ns', 'Namespace', 'm'],
      ['cron', 'When', 'm'],
      ['keep', 'Keep', 'n'],
      ['lastRun', 'Last run', 'n'],
    ],
    insp: [
      ['VM', 'vm'],
      ['When', 'cron'],
      ['Keep', 'keep'],
      ['Last run', 'lastRun'],
      ['Last result', 'lastStatus'],
      ['Next run', 'nextRun'],
    ],
    acts: ['run', 'pause', 'delete'],
    canCreate: true,
  },
  netpols: {
    l: 'Network policies',
    empty: 'No Kubernetes NetworkPolicies.',
    I: Route,
    kind: 'NetworkPolicy',
    cols: [
      ['name', 'Policy'],
      ['ns', 'Namespace', 'm'],
      ['types', 'Types', 'm'],
      ['selector', 'Pod selector', 'm'],
      ['ingress', 'Ingress rules', 'n'],
      ['egress', 'Egress rules', 'n'],
      ['age', 'Age', 'n'],
    ],
    insp: [
      ['Namespace', 'ns'],
      ['Types', 'types'],
      ['Pod selector', 'selector'],
      ['Ingress rules', 'ingress'],
      ['Egress rules', 'egress'],
    ],
    extraTitle: 'Ingresses',
    extraCols: [
      ['name', 'Ingress'],
      ['ns', 'Namespace', 'm'],
      ['cls', 'Class', 'm'],
      ['hosts', 'Hosts', 'm'],
      ['tls', 'TLS', 'm'],
      ['backends', 'Backends', 'm'],
    ],
    acts: [],
  },
};

export function emptyData() {
  const out = {};
  for (const [k, meta] of Object.entries(RES_META)) {
    out[k] = {
      ...meta,
      rows: [],
      extra: meta.extraTitle
        ? { title: meta.extraTitle, cols: meta.extraCols, rows: [] }
        : undefined,
    };
  }
  return out;
}

/** Global navigation (apple.com-style mega-menus). Each item: [pageId, label?, blurb]. */
export const NAV = [
  {
    g: 'Overview',
    tone: 'sky',
    items: [
      ['mission', 'Mission Control', 'The whole fleet at a glance, live.'],
      ['console', 'Consoles', 'Open a live screen on any running guest.'],
      ['monitoring', 'Monitoring', 'Capacity headroom and platform versions.'],
      ['topology', 'Topology', 'How nodes, machines and networks connect.'],
    ],
  },
  {
    g: 'Compute',
    tone: 'violet',
    items: [
      ['vms', null, 'Create, size, start and migrate machines.'],
      ['hosts', null, 'Nodes, load and maintenance.'],
      ['gpus', null, 'Passthrough and vGPU inventory per node.'],
      ['gryvia', 'Gryvia', 'Container GPU nodes, tenants and GPU-hour usage.'],
      ['templates', null, 'Current OS releases, ready to boot.'],
      ['images', null, 'Golden images and import jobs.'],
      ['pods', null, 'Workloads running next to your VMs.'],
      ['workloads', null, 'Deployments, StatefulSets and DaemonSets.'],
      ['machinesets', null, 'Fleets of identical machines, scaled up and down.'],
      ['autoscaler', 'VM autoscaler', 'Scale machine sets and hot-add CPU and memory from utilisation or a schedule.'],
      ['migrations', null, 'Live migrations in flight.'],
      ['maintenance', 'Maintenance', 'Evacuate a node, then rebalance.'],
      ['failover', 'Failover check', 'If a node failed, could every running machine restart elsewhere?'],
      ['balancer', null, 'Node load and suggested moves to even it out; optional automation.'],
    ],
  },
  {
    g: 'Storage and network',
    tone: 'amber',
    items: [
      ['pvcs', null, 'Volumes, classes and resize.'],
      ['snapshots', null, 'Point-in-time copies and restore.'],
      ['schedules', null, 'Recurring VM snapshots on a cron.'],
      ['backups', null, 'Copies of a machine’s disks, now or on a schedule.'],
      ['protectionreport', 'Protection report', 'Which machines are protected, at risk or unprotected, and why.'],
      ['storagehealth', 'Storage health', 'Usage per volume and per pool.'],
      ['orphans', null, 'Bound claims that no machine or pod uses, and reclaim.'],
      ['atlas', null, 'Ceph snapshots and S3 backups via Atlas.'],
      ['dr', 'DR and Velero', 'Velero backups and restores of cluster objects.'],
      ['networks', null, 'Secondary networks and CIDRs.'],
      ['cilium', 'Cilium', 'Agents, policies and recent flows.'],
      ['netpols', null, 'NetworkPolicies and Ingress routes.'],
      ['netra', 'Netra', 'eBPF flows, drops and VM network view.'],
      ['paqtra', 'Paqtra', 'Cilium flow history, drops and policy posture.'],
      ['netaccess', 'Network access', 'What each VM may reach: presets, learn mode, timed changes.'],
    ],
  },
  {
    g: 'Security',
    tone: 'rose',
    items: [
      ['alerts', null, 'Warnings across the cluster.'],
      ['channels', 'Notification channels', 'Where alerts are sent: email, Slack, Teams, PagerDuty, webhooks.'],
      ['soc', null, 'Detections, hunts and SIEM export.'],
      ['hunting', 'Threat hunting', 'Hunts, playbooks, attack surface and SIEM export.'],
      ['findings', null, 'Configuration risks in VM specs, plus scanner CVEs when a scan ran.'],
      ['compliance', 'Compliance', 'CIS and framework scores with reports.'],
      ['audit', null, 'Changes made through Veyron and who made them. kubectl changes are not recorded here.'],
      ['users', 'Users and roles', 'Console accounts and Kubernetes RBAC.'],
      ['tenancy', 'Tenants and groups', 'Tenants, groups of accounts, the three roles, and stored automation.'],
    ],
  },
  {
    g: 'Operations',
    tone: 'emerald',
    items: [
      ['enterprise', 'Workflow center', 'Readiness assessments and durable VM power requests.'],
      ['health', 'Health', 'Is everything working? Plain-English checks with one-click fixes.'],
      ['costs', 'Costs', 'Estimated monthly run-rate and budgets.'],
      ['recommendations', null, 'Machines whose configuration is worth a change.'],
      ['slo', 'SLOs', 'Availability targets and error-budget burn.'],
      ['incidents', null, 'Breaches and failures on one timeline.'],
      ['events', null, 'Recent Kubernetes events, cluster-wide.'],
    ],
  },
  {
    g: 'Platform',
    tone: 'graphite',
    items: [
      ['operators', null, 'Controllers and what they manage.'],
      ['helm', null, 'Installed charts and revisions.'],
      ['quotas', null, 'Namespaces and their resource limits.'],
      ['gitops', 'GitOps and catalog', 'Repository sync and the template catalog.'],
      ['crds', null, 'Every CRD and how many objects it has.'],
      ['clusters', 'Clusters', 'Kubeconfig contexts this API can switch to.'],
    ],
  },
  {
    g: 'AI',
    tone: 'violet',
    items: [
      ['ai', 'Veyron AI', 'Assistant, MCP, model and guardrails.'],
      ['proposals', 'Proposals', 'Changes the AI drafted, waiting for a human.'],
      ['investigations', 'Investigations', 'Root-cause reports for failures, written automatically.'],
      ['sandboxes', 'Agent sandboxes', 'Disposable VMs where agents run code.'],
      ['models', 'Models', 'Serve an open model inside your cluster.'],
    ],
  },
  { g: 'Settings', tone: 'graphite', page: 'settings', items: [['settings', 'Settings', 'Accounts, policy and integrations.']] },
];

/** Every routable page, in menu order. */
export const PAGE_ORDER = NAV.flatMap((g) => g.items.map(([id]) => id));

/** Section-identity tone per page id, derived from NAV group membership. */
export const TONE_BY_PAGE = Object.fromEntries(NAV.flatMap((g) => g.items.map(([id]) => [id, g.tone || null])));

/** Display label per page id (falls back to the resource label). */
export function pageLabel(id) {
  for (const g of NAV) {
    const hit = g.items.find(([pid]) => pid === id);
    if (hit) return hit[1] || RES_META[id]?.l || id;
  }
  return RES_META[id]?.l || id;
}

/** Menu blurb per page id. */
export function pageGroup(id) {
  return NAV.find((g) => g.items.some(([pid]) => pid === id))?.g || '';
}

export function pageBlurb(id) {
  for (const g of NAV) {
    const hit = g.items.find(([pid]) => pid === id);
    if (hit) return hit[2] || '';
  }
  return '';
}

/** Dashboards served by insights.jsx rather than the resource table. */
export const INSIGHT_PAGES = [
  'costs', 'slo', 'compliance', 'hunting', 'users', 'tenancy', 'gitops', 'clusters', 'storagehealth', 'cilium', 'health',
];

/** Veyron AI pages, served by aipages.jsx. */
export const AI_PAGES = ['ai', 'proposals', 'investigations', 'sandboxes', 'models'];

export const CHAPTER_PAGES = new Set(['monitoring', 'topology', 'dr', 'netra', 'paqtra', 'netaccess', 'gryvia', 'maintenance', 'failover', 'protectionreport', 'enterprise', ...INSIGHT_PAGES, ...AI_PAGES]);

/** Story pages that render full-bleed, without the local toolbar. */
export const FULL_BLEED_PAGES = new Set([
  'mission', 'console', 'monitoring', 'topology', 'dr', 'netra', 'paqtra', 'netaccess', 'gryvia', 'maintenance', 'failover', 'protectionreport', 'enterprise', ...INSIGHT_PAGES, ...AI_PAGES,
]);

export const CHAPTER_ICONS = {
  enterprise: ClipboardCheck,
  monitoring: Activity,
  topology: Map,
  dr: Cloud,
  netra: Radar,
  paqtra: Waypoints,
  netaccess: ShieldCheck,
  maintenance: Wrench,
  failover: Server,
  protectionreport: ShieldCheck,
  gryvia: Cpu,
  costs: Wallet,
  slo: Target,
  compliance: ClipboardCheck,
  hunting: Crosshair,
  users: Users,
  tenancy: Users,
  gitops: GitBranch,
  clusters: Globe,
  storagehealth: HeartPulse,
  cilium: Shuffle,
  health: HeartPulse,
  ai: Sparkles,
  proposals: ClipboardList,
  investigations: SearchCheck,
  sandboxes: Container,
  models: BrainCircuit,
};

/**
 * The one-line summary on a grid card: the next three columns after name and status.
 * A bare number ("2", "19") says nothing on its own, so it gets its column label
 * ("vCPU 2"); values that carry a unit or are words ("4 GiB", "Running") stand alone.
 * `full` spells every value out with its label, for a hover title.
 */
export function cardMeta(cols, row) {
  const cells = cols.slice(2, 5).map((c) => {
    const raw = row[c[0]];
    const v = raw == null || raw === '' || raw === '—' ? '—' : `${raw}${c[3] || ''}`;
    return { label: c[1], v, bare: /^\d+(\.\d+)?$/.test(v) };
  });
  return {
    text: cells.map((c) => (c.bare ? `${c.label} ${c.v}` : c.v)).join(' · '),
    full: cells.map((c) => `${c.label}: ${c.v}`).join(' · '),
  };
}
