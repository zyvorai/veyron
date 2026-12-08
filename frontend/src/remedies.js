// What went wrong, in plain words, and what the console can really do about it. Pure: a remedy is data,
// remedyRun.js carries an action out. An action is listed only when the server has a route that does
// the whole job; anything that needs a cluster or host change is `steps` for a person to run.

import { machineEntry, mechanismFor } from './snapshotCaps.js';
import { phaseKind } from './vmActions.js';
import { ageMinutes, cycleFirst, isStarting, lostControl, lostVm } from './attention.js';
import { canMutate, normRole } from './roles.js';
import { vmHash } from './routes.js';

/** A snapshot or backup still Pending after this long is treated as stuck. */
export const STUCK_MIN = 15;

const code = (title, text, command) => ({ title, text, command });
/** The capability answer's marker for a machine FluxVM cannot control (`snapshot_caps.rs`). */
const POWER_CYCLE = 'Power cycle';

export const STEPS = {
  qmp: code(
    'So it does not happen again (on the node)',
    'FluxVM’s service must keep /run/fluxvm when it restarts. Check the unit has this line, then reload systemd.',
    "grep RuntimeDirectoryPreserve /etc/systemd/system/fluxvm.service /usr/lib/systemd/system/fluxvm.service\n# expected: RuntimeDirectoryPreserve=yes\nsudo systemctl daemon-reload",
  ),
  disk: code('Free space on the node', 'List what uses the most room, then remove what you no longer need.', 'df -h /var/lib/fluxvm\nsudo du -xh /var/lib/fluxvm --max-depth=1 | sort -h | tail -n 8'),
  cache: code('Fix the image cache folder (on the node)', 'kairon-node cannot write its image cache.', 'sudo chown -R 65532:65532 /var/lib/kairon-node/image-cache'),
  relay: code('Check the node relay', 'Veyron reaches the node through kairon-node’s relay. The Health page checks the key; these check the service.', 'kubectl -n kairon-system get pods -o wide\nkubectl -n kairon-system logs daemonset/kairon-node --tail=50'),
  cbt: code(
    'Turn on incremental backups (cluster administrator)',
    'Kairon needs this value, and each node needs QEMU 5.1 or newer. kairon-node then labels capable nodes itself; do not label them by hand.',
    'helm upgrade kairon <kairon-chart> -n kairon-system --reuse-values --set node.cbtBackup.enabled=true\nkubectl get nodes -L kairon.zyvor.dev/cbt',
  ),
  node: code('Look at the node', 'On the node itself, or with kubectl.', 'kubectl describe node <node>\n# on the node:\nsudo systemctl status k3s kubelet fluxvm\njournalctl -u fluxvm -n 100'),
  guestAgent: code('Install the guest agent (inside the machine)', 'Debian/Ubuntu first, then Fedora/Rocky. On Windows install the virtio-win guest tools.', 'sudo apt-get install -y qemu-guest-agent && sudo systemctl enable --now qemu-guest-agent\nsudo dnf install -y qemu-guest-agent && sudo systemctl enable --now qemu-guest-agent'),
};

/** CSI snapshot add-ons, from the capability answer (the server writes the commands). */
export function csiSteps(caps) {
  const snippet = caps?.fix?.snippet;
  return snippet
    ? code('To get disk snapshots (cluster administrator)', caps.fix.note || 'Veyron never installs anything. Run these yourself.', snippet)
    : null;
}

// Order matters: the first match wins.
const KNOWN = [
  ['qmp', /control socket is missing|connecting to QMP socket/i, 'FluxVM has lost its control connection to this machine', 'The hypervisor is still running the guest, but nothing can control it (pause, snapshot, resize, console) until it is powered off and on again. Shutting it down from inside first avoids losing data.'],
  ['nopvc', /no PVC-backed/i, 'This machine’s disk lives on its node', 'A disk snapshot copies a cluster volume, and this machine has none. A checkpoint saves its memory and disk on the node instead.'],
  ['volumes', /boots from volumes|uses PersistentVolumeClaims/i, 'This machine boots from volumes', 'Backups and clones copy only disks kept on the node, not volumes. Take a snapshot instead.'],
  ['nonode', /not on a node yet/i, 'The machine has not been placed on a node', 'There is no disk to copy until it has started once.'],
  ['csi', /VolumeSnapshotClass|snapshot[- ]controller|volumesnapshot\S* (not found|CRD)|CSI (driver|snapshot).*(not|missing)/i, 'The cluster cannot snapshot volumes', 'The CSI snapshot add-ons are missing or do not cover this storage.'],
  ['s3creds', /backup-credentials|Secret '[^']*' (does not exist|needs the label|is missing)/i, 'The S3 credentials are missing or unreadable', 'Kairon reads the keys from a labelled Secret in the machine’s namespace.'],
  ['cbt', /kairon\.zyvor\.dev\/cbt|incremental S3 backups/i, 'No node can take S3 backups', 'Kairon has to be set up for incremental backups first.'],
  ['nostop', /did not stop within/i, 'The machine did not stop in time', 'It was asked to stop and may still be shutting down, so it was not started again. Start it once it shows as stopped.'],
  ['noruntime', /no existing runtime/i, 'The machine has no runtime to halt', 'Start it first; it can be stopped once it has run.'],
  ['hotplug', /hot.?plug|max(Cpu|Memory)|grow-only|cannot (be )?(shrunk|shrink)|restart (is )?(needed|required)/i, 'That change cannot be made while the machine runs', 'Live changes can only grow, up to the ceiling set when the machine was created. Resize with a restart instead.'],
  ['quota', /quota/i, 'A quota would be exceeded', 'The namespace is not allowed that much. An administrator can raise the quota.'],
  ['space', /no space left|disk.?pressure|insufficient disk/i, 'The node is out of disk space', 'Nothing can be written until space is freed on the node.'],
  ['cache', /image-cache[^\n]*permission denied|permission denied[^\n]*image-cache/i, 'The node cannot write its image cache', 'A folder on the node has the wrong owner.'],
  ['image', /digest mismatch|checksum|(download|pull)\w*[^\n]*(fail|error|40[134])|is not resolved yet/i, 'The disk image could not be fetched', 'Check that the address still serves the file and that the SHA-256 matches. Then retry, or create the machine again.'],
  ['capacity', /unschedulable|insufficient (cpu|memory|resources)|no (suitable|eligible|capable) node|didn.t match|nodes? (are|is) available/i, 'No node can take it', 'Every node is full, cordoned or missing something the machine asks for.'],
  ['agent', /guest.?agent|qemu-ga/i, 'The guest agent is not answering', 'The action runs inside the guest and needs the QEMU guest agent there.'],
  ['relay', /relay|console token|KAIRON_NODE/i, 'Veyron cannot reach the node', 'The request goes through kairon-node, which did not answer or refused the key.'],
];

/** The known problem behind a server message, or null. */
export function diagnose(text) {
  const s = String(text || '');
  const hit = KNOWN.find(([, re]) => re.test(s));
  return hit ? { code: hit[0], title: hit[2], explain: hit[3] } : null;
}

const act = (id, label, role, extra = {}) => ({ id, label, role, ...extra });
const open = (label, hash, role = 'read', extra = {}) => act('open', label, role, { hash, ...extra });
const startVm = (ns, vm, primary) => act('start-vm', `Start ${vm}`, 'write', { ns, vm, primary });
const powerCycle = (ns, vm, why, primary = true) => act('power-cycle', 'Power-cycle…', 'write', { ns, vm, why, primary });

const find = (ctx, ns, name) => (ctx.vms || []).find((v) => v.ns === ns && v.name === name) || null;
/** True only when the machine list is loaded and the machine is not in it. */
const gone = (ctx, ns, name) => !!ctx.vms?.length && !find(ctx, ns, name);

function stuck(row, now) {
  if (row.status !== 'Pending') return false;
  const m = ageMinutes(row.created || row.age, now);
  return m != null && m >= STUCK_MIN;
}

/** Actions and steps that go with a known problem on one machine. */
function forProblem(p, ns, vm) {
  const actions = [];
  const steps = [];
  if (!p) return { actions, steps };
  if (p.code === 'qmp') {
    actions.push(powerCycle(ns, vm, 'qmp'), open('How to reach the guest (to shut it down first)', vmHash(ns, vm, 'Network')));
    steps.push(STEPS.qmp);
  }
  if (p.code === 'nostop') actions.push(startVm(ns, vm, true));
  if (p.code === 'volumes') actions.push(open('Open Protection (take a snapshot)', vmHash(ns, vm, 'Protection'), 'write', { control: true, ns, vm }));
  if (p.code === 'hotplug') actions.push(open('Resize with a restart', vmHash(ns, vm, 'Ops'), 'write', { control: true, ns, vm }));
  if (p.code === 'quota') actions.push(open('Open quotas', '#/quotas'));
  if (p.code === 'space') { actions.push(open('Open Health', '#/health')); steps.push(STEPS.disk); }
  if (p.code === 'cache') { actions.push(open('Open Health', '#/health')); steps.push(STEPS.cache); }
  if (p.code === 'capacity') actions.push(open('Open hosts', '#/hosts'));
  if (p.code === 'relay') { actions.push(open('Open Health', '#/health')); steps.push(STEPS.relay); }
  if (p.code === 'agent') { actions.push(open('Open the Guest tab', vmHash(ns, vm, 'Guest'))); steps.push(STEPS.guestAgent); }
  return { actions, steps };
}

const TRANSIENT = /asked the guest to power off|copying the disk|in progress|waiting for guarded/i;

/** A restart or resize that did not finish: say what state the machine is in and offer the way out. */
function failedPowerTask(task, ns, vm, kind) {
  const what = task.operation === 'resize' ? 'Resize' : 'Restart';
  const running = kind === 'running';
  const off = kind === 'halted';
  return {
    tone: 'err',
    title: off ? `${what} failed: ${vm} is OFF` : running ? `${what} of ${vm} failed` : `${what} failed: ${vm} was told to power off`,
    explain: task.reason || 'Veyron did not finish it.',
    said: '',
    actions: [...(running ? [] : [startVm(ns, vm, true)]), open('See its events', vmHash(ns, vm, 'Events'))],
    steps: [],
  };
}

function vmRemedy(row) {
  const ns = row.ns || 'default';
  const vm = row.name;
  // kairon-node's RuntimeControllable=False wins over whatever else status.message says.
  const lost = lostControl(row);
  const said = row.control?.message || row.message || '';
  const p = lost ? diagnose('control socket is missing') : diagnose(said);
  const runtimeError = !!row.control && !lost;
  const kind = phaseKind(row.baseStatus || row.status, { deleting: row.deleting });
  if (kind === 'deleting' || row.powerOp) return null;
  if (row.powerTask?.phase === 'failed') return failedPowerTask(row.powerTask, ns, vm, kind);
  const broken = kind === 'error' || row.status === 'Unknown';
  const waiting = row.status === 'Pending' && !isStarting(row);
  const noted = !!said && !TRANSIENT.test(said) && kind !== 'busy';
  if (!broken && !waiting && !noted && !runtimeError && p?.code !== 'qmp') return null;

  const extra = forProblem(p, ns, vm);
  const actions = [...extra.actions];
  if (kind === 'halted') actions.unshift(startVm(ns, vm, true));
  else if ((broken || runtimeError) && p?.code !== 'qmp') actions.unshift(powerCycle(ns, vm, 'error', !actions.length));
  actions.push(open('See its events', vmHash(ns, vm, 'Events')));
  return {
    tone: broken || p?.code === 'qmp' ? 'err' : 'warn',
    title: p?.title || (runtimeError ? `FluxVM reports an error on ${vm}` : broken ? `${vm} is in ${row.status} state` : waiting ? `${vm} is still waiting to start` : 'Kairon reports a problem'),
    explain: p?.explain
      || (runtimeError
        ? 'The guest is still running, but control operations on it may fail. Read the events; a power cycle starts it with a fresh hypervisor process.'
        : broken
        ? 'Kairon could not bring the machine to the state asked for. Power-cycling it makes Kairon try again; its disk is kept.'
        : waiting ? 'It has not been placed or started yet. Its events say why.' : 'The machine keeps its current state until this is resolved.'),
    said,
    actions,
    steps: extra.steps,
  };
}

function snapshotRemedy(row, ctx) {
  const failed = /^(failed|error)$/i.test(row.status || '');
  const late = stuck(row, ctx.now);
  if (!failed && !late) return null;
  const ns = row.ns || 'default';
  const vm = row.vm && row.vm !== '—' ? row.vm : '';
  const p = diagnose(row.reason);
  const actions = [];
  const steps = [];
  const mech = vm ? mechanismFor(ctx.caps, ns, vm) : { mechanism: 'unknown' };
  let explain = p?.explain || (late
    ? 'The cluster has not finished it. A disk snapshot stays Pending when no snapshot controller or driver picks it up.'
    : 'Kairon could not take this snapshot. The record holds no usable copy.');
  if (!vm || gone(ctx, ns, vm)) {
    explain += ' Its machine no longer exists, so it cannot be taken again.';
  } else if (lostVm(ctx.vms, ns, vm) || machineEntry(ctx.caps, ns, vm)?.checkpoints?.missing?.includes(POWER_CYCLE)) {
    actions.push(powerCycle(ns, vm, 'qmp'));
    explain += ` ${cycleFirst(vm)}`;
  } else if (mech.mechanism === 'checkpoint') {
    actions.push(act('take-snapshot', 'Take a checkpoint instead', 'write', { ns, vm, primary: true }));
    explain += ` A checkpoint (memory and disk, kept on the node) works for ${vm} now.`;
  } else if (mech.mechanism === 'disk') {
    actions.push(act('take-snapshot', 'Try again', 'write', { ns, vm, primary: true }));
  } else if (mech.mechanism === 'none') {
    const missing = machineEntry(ctx.caps, ns, vm)?.checkpoints?.missing || [];
    if (missing.includes('Running or Paused Machine')) {
      actions.push(startVm(ns, vm, true));
      explain += ` Start ${vm}, then a checkpoint can be taken.`;
    } else {
      explain += ` Neither kind of snapshot works for ${vm} right now: ${mech.why}`;
    }
  }
  if (!late || vm) actions.push(act('delete-record', failed ? 'Delete the failed record' : 'Delete it', 'write', { page: 'snapshots', row }));
  if (mech.mechanism !== 'disk') {
    const s = csiSteps(ctx.caps);
    if (s) steps.push(s);
  }
  return { tone: failed ? 'err' : 'warn', title: p?.title || (late ? 'This snapshot is stuck' : 'This snapshot failed'), explain, said: row.reason, actions, steps };
}

function backupRemedy(row, ctx) {
  const failed = /^(failed|error)$/i.test(row.status || '');
  const late = row.status === 'Pending' && (ageMinutes(row.created, ctx.now) ?? 0) >= STUCK_MIN;
  if (!failed && !late) return null;
  const ns = row.ns || 'default';
  const vm = row.vm && row.vm !== '—' ? row.vm : '';
  const p = diagnose(row.reason);
  const actions = [];
  const steps = [];
  const missing = !vm || gone(ctx, ns, vm);
  if (!missing) {
    if (p?.code === 'volumes') actions.push(act('take-snapshot', 'Take a snapshot instead', 'write', { ns, vm, primary: true }));
    else if (p?.code === 'nonode') actions.push(startVm(ns, vm, true));
    else if (p?.code === 's3creds') actions.push(act('s3-credentials', 'Add S3 credentials', 'admin', { namespace: ns, primary: true }));
    if (failed && p?.code !== 'volumes') actions.push(act('retry-backup', 'Back up again', 'write', { ns, vm, primary: !actions.length }));
  }
  if (p?.code === 'cbt') steps.push(STEPS.cbt);
  if (p?.code === 'relay' || late) steps.push(STEPS.relay);
  actions.push(act('delete-record', failed ? 'Delete the failed record' : 'Delete it', 'write', { page: 'backups', row }));
  if (!missing) actions.push(open(`Open ${vm}`, vmHash(ns, vm)));
  return {
    tone: failed ? 'err' : 'warn',
    title: p?.title || (late ? 'This backup has not started' : 'This backup failed'),
    explain: (p?.explain || (late ? 'kairon-node on the machine’s node has not picked it up.' : 'There is no usable copy in this record.'))
      + (missing ? ' Its machine no longer exists.' : ''),
    said: row.reason,
    actions,
    steps,
  };
}

function migrationRemedy(row, ctx) {
  const status = row.status || '';
  const ns = row.ns || 'default';
  const vm = row.vm && row.vm !== '—' ? row.vm : '';
  const there = vm && !gone(ctx, ns, vm);
  const openVm = there ? [open(`Open ${vm}`, vmHash(ns, vm))] : [];
  if (/^needsrecovery$/i.test(status)) {
    return {
      tone: 'err',
      title: 'This migration needs a person to decide',
      explain: 'The transfer stopped at a point where Kairon cannot tell which node holds the live machine. Choosing wrongly can run it twice and corrupt its disk, so the console offers no button.',
      said: row.reason,
      actions: openVm,
      steps: [code('Inspect both nodes, then attest the outcome', 'Run only after you have checked which node is running the guest.', `kaironctl get migration ${row.name} -n ${ns} -o yaml\nkaironctl recover --help`)],
    };
  }
  const blocked = /^blocked$/i.test(status);
  if (!blocked && !/^(failed|error|cancell?ed|aborted)$/i.test(status)) return null;
  const p = diagnose(row.reason);
  const actions = [];
  if (!blocked && there && find(ctx, ns, vm)?.status !== 'Halted') actions.push(act('retry-migration', 'Try again…', 'write', { ns, vm, primary: true }));
  if (blocked) actions.push(act('cancel-migration', 'Cancel the request…', 'write', { row }));
  actions.push(open('Open hosts', '#/hosts'), ...openVm);
  return {
    tone: blocked ? 'warn' : 'err',
    title: blocked ? 'Kairon will not start this migration yet' : `This migration ${/cancel/i.test(status) ? 'was cancelled' : 'did not happen'}`,
    explain: p?.explain || (blocked
      ? 'Something has to change first: a second Ready node, a free device, or storage the other node can reach.'
      : `The machine stays where it was. The record is Kairon’s history and cannot be deleted from here.`),
    said: row.reason,
    actions,
    steps: [],
  };
}

function hostRemedy(row) {
  const maintenance = open('Open Maintenance (move machines off)', '#/maintenance');
  if (row.status === 'Cordoned') {
    return {
      tone: 'warn',
      title: `${row.name} is cordoned`,
      explain: 'Nothing new is scheduled here. Machines already on it keep running. Uncordon it when the work on it is done.',
      actions: [act('uncordon', 'Uncordon…', 'admin', { node: row.name, primary: true }), maintenance],
      steps: [],
    };
  }
  if (row.status && row.status !== 'Ready') {
    return {
      tone: 'err',
      title: `${row.name} is not ready`,
      explain: 'The cluster cannot hear from this node. The console cannot repair a node; someone with access to it has to.',
      actions: [maintenance, open('See cluster events', '#/events')],
      steps: [STEPS.node],
    };
  }
  if ((row.cpu ?? 0) >= 90 || (row.mem ?? 0) >= 90) {
    return {
      tone: 'warn',
      title: `${row.name} is under pressure`,
      explain: `CPU ${row.cpu ?? 0}% and memory ${row.mem ?? 0}%. Move some machines elsewhere or stop ones you do not need.`,
      actions: [{ ...maintenance, label: 'Open Maintenance (rebalance)', primary: true }, open('Open machines', '#/vms')],
      steps: [],
    };
  }
  return null;
}

function scheduleRemedy(row, ctx) {
  const ns = row.ns || 'default';
  const vm = (ctx.vms || []).some((v) => v.name === row.vm && v.ns === ns) ? row.vm : '';
  const openVm = vm ? [open(`Protection of ${vm}`, vmHash(ns, vm, 'Protection'))] : [];
  const del = act('delete-record', 'Delete the schedule', 'write', { page: 'schedules', row });
  if (row.status === 'Legacy') {
    return {
      tone: 'warn',
      title: 'This schedule never runs',
      explain: 'It was written by an older Veyron and Kairon does not read it. Delete it and create the schedule again with New.',
      actions: [del, ...openVm],
      steps: [],
    };
  }
  if (row.status === 'Paused') {
    return {
      tone: 'info',
      title: 'This schedule is paused',
      explain: 'No snapshots are taken until it is resumed.',
      actions: [act('resume-schedule', 'Resume', 'write', { row, primary: true }), del],
      steps: [],
    };
  }
  const bad = /^(error|failed)/i.test(row.lastRun || '') || (row.lastStatus && !/^(—|ok|success|succeeded|ready|pending|running|created)$/i.test(row.lastStatus));
  if (!bad) return null;
  const p = diagnose(row.lastStatus);
  return {
    tone: 'err',
    title: p?.title || 'The last run failed',
    explain: p?.code === 'nopvc'
      ? 'Schedules take disk snapshots only, and this machine has no volume to snapshot, so every run will fail. Pause or delete the schedule and take checkpoints by hand.'
      : p?.explain || 'The schedule is still active and will try again at its next time.',
    said: row.lastStatus,
    actions: [
      ...(p?.code === 'nopvc'
        ? [...(vm ? [act('take-snapshot', 'Take a checkpoint now', 'write', { ns, vm, primary: true })] : [])]
        : [act('run-schedule', 'Run now', 'write', { row, ns, vm: row.vm, primary: true })]),
      act('pause-schedule', 'Pause', 'write', { row }),
      del,
      ...openVm,
    ],
    steps: [],
  };
}

const ALERTS = [
  [/FailedScheduling/i, 'Something cannot be placed on any node.', '#/hosts', 'Open hosts'],
  [/FailedMount|FailedAttachVolume|ProvisioningFailed/i, 'A volume cannot be attached or created.', '#/pvcs', 'Open storage'],
  [/BackOff|CrashLoop|Unhealthy/i, 'A program keeps failing or does not pass its health check.', '#/health', 'Open Health'],
  [/Evict|Pressure|OOM/i, 'A node ran short of memory or disk and stopped something.', '#/hosts', 'Open hosts'],
  [/ImagePull|ErrImage/i, 'A container image cannot be downloaded.', '#/pods', 'Open pods'],
  [/NodeNotReady/i, 'A node stopped answering.', '#/hosts', 'Open hosts'],
];

function alertRemedy(row) {
  if (/resolved/i.test(row.status || '')) return null;
  const hit = ALERTS.find(([re]) => re.test(row.name));
  const p = diagnose(row.message);
  return {
    tone: 'warn',
    title: p?.title || hit?.[1] || 'Kubernetes reported a warning',
    explain: `${p?.explain || 'The alert is a Warning event from the cluster.'} “Resolve” hides it here; it fixes nothing, and it comes back if the event happens again.`,
    said: row.message,
    actions: [
      ...(row.needsPowerCycle ? [powerCycle(row.ns, row.objectName, 'qmp')] : []),
      ...(row.objectKind === 'Machine' ? [open(`Open ${row.objectName}`, vmHash(row.ns, row.objectName))] : []),
      ...(hit ? [open(hit[3], hit[2])] : [open('See cluster events', '#/events')]),
      act('resolve-alert', 'Resolve (hide)', 'write', { alertId: row.id }),
    ],
    steps: [],
  };
}

function incidentRemedy(row) {
  if (row.status === 'Resolved') return null;
  const p = diagnose(row.description);
  const vm = row.vm && row.vm !== '—' ? row.vm : '';
  const ns = row.ns && row.ns !== '—' ? row.ns : 'default';
  const extra = vm ? forProblem(p, ns, vm) : { actions: [], steps: [] };
  return {
    tone: 'warn',
    title: p?.title || 'What you can do',
    explain: p?.explain || 'An incident is a record of something that went wrong; it closes when its cause goes away. Open what it is about to act on it.',
    actions: [...extra.actions, ...(vm ? [open(`Open ${vm}`, vmHash(ns, vm))] : []), open('Root-cause reports', '#/investigations'), open('Health checks', '#/health')],
    steps: extra.steps,
  };
}

/** The Guest tab when no agent answers. */
export function guestRemedy({ ns, name, running, agentEnabled, status, lost }) {
  if (lost) {
    return {
      tone: 'err',
      title: 'FluxVM has lost its control connection to this machine',
      explain: cycleFirst(name),
      actions: [powerCycle(ns, name, 'qmp')],
      steps: [STEPS.qmp],
    };
  }
  if (!running) {
    return {
      tone: 'info',
      title: 'The machine is not running',
      explain: 'Nothing inside the guest can be read until it runs.',
      actions: status === 'Halted' || status === 'Stopped' ? [startVm(ns, name, true)] : [],
      steps: [],
    };
  }
  const off = agentEnabled === false;
  return {
    tone: 'warn',
    title: off ? 'The guest agent is not enabled for this machine' : 'No guest agent is answering',
    explain: off
      ? 'Set spec.guestAgent on the machine (YAML tab), then install the agent inside the guest. The console cannot install software in a guest it cannot talk to.'
      : 'Install and start the agent inside the guest; the console cannot do that without the agent. It can take a minute after boot.',
    actions: [
      open('Open the YAML tab', vmHash(ns, name, 'YAML'), 'write'),
      open('Open console and access', vmHash(ns, name, 'Network')),
    ],
    steps: [STEPS.guestAgent],
  };
}

function claimRemedy(row) {
  if (row.status !== 'Pending' || isStarting(row)) return null;
  return {
    tone: 'warn',
    title: 'No volume has been bound to this claim',
    explain: 'Either its storage class cannot create one, or the class waits until a machine or pod uses the claim. Its events say which. A claim nothing needs can be deleted.',
    actions: [open('See cluster events', '#/events')],
    steps: [code('Check the storage class', 'WaitForFirstConsumer is normal for an unused claim.', 'kubectl get storageclass\nkubectl describe pvc -n <namespace> <claim>')],
  };
}

const BY_KIND = {
  VirtualMachine: vmRemedy,
  Snapshot: snapshotRemedy,
  Backup: backupRemedy,
  Migration: migrationRemedy,
  Host: hostRemedy,
  Schedule: scheduleRemedy,
  Alert: alertRemedy,
  Incident: incidentRemedy,
  PersistentVolumeClaim: claimRemedy,
};

// Actions that need FluxVM to control the machine; `control` marks links that lead to one.
const NEEDS_CONTROL = new Set(['take-snapshot', 'retry-backup', 'retry-migration', 'run-schedule']);

/** Swaps every action that would fail on an uncontrollable machine for the power cycle it needs. */
function gate(remedy, vms) {
  if (!remedy) return remedy;
  const blocked = (a) => (NEEDS_CONTROL.has(a.id) || a.control) && lostVm(vms, a.ns, a.vm);
  const first = remedy.actions.find(blocked);
  if (!first) return remedy;
  const rest = remedy.actions.filter((a) => !blocked(a)).map((a) => (a.id === 'power-cycle' ? a : { ...a, primary: false }));
  const cycles = rest.some((a) => a.id === 'power-cycle');
  return {
    ...remedy,
    explain: `${remedy.explain} ${cycleFirst(first.vm)}`,
    actions: cycles ? rest : [powerCycle(first.ns, first.vm, 'qmp'), ...rest],
  };
}

/** The remedy for one row, or null when nothing is wrong with it. */
export function remedyFor(kind, row, ctx = {}) {
  if (!row || !BY_KIND[kind]) return null;
  return gate(BY_KIND[kind](row, { now: Date.now(), ...ctx }), ctx.vms);
}

/** The remedy for a server error seen while operating on one machine, or null when it is not a known one. */
export function errorRemedy(message, { ns, name, caps, vms } = {}) {
  const p = diagnose(message);
  if (!p) return null;
  const extra = name ? forProblem(p, ns || 'default', name) : { actions: [], steps: [] };
  if (p.code === 'csi') { const s = csiSteps(caps); if (s) extra.steps.push(s); }
  if (p.code === 'cbt') extra.steps.push(STEPS.cbt);
  return gate({ tone: 'warn', title: p.title, explain: p.explain, actions: extra.actions, steps: extra.steps }, vms);
}

export function allowed(role, action) {
  if (action.role === 'admin') return normRole(role) === 'admin';
  if (action.role === 'write') return canMutate(role);
  return true;
}

/** Actions this role may press, and the role needed for those it may not. */
export function splitByRole(role, actions) {
  const yes = actions.filter((a) => allowed(role, a));
  const no = actions.filter((a) => !allowed(role, a));
  const needs = no.length ? (no.every((a) => a.role === 'admin') ? 'admin' : 'write') : '';
  return { yes, needs, hidden: no.map((a) => a.label.replace(/…$/, '')) };
}
