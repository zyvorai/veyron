// "Show the command": the kubectl equivalent of a delete, and the small store behind the panel that shows
// what was just run. Workload and app commands come from the server, which builds them from what it applies.
//
// Each entry below was written from the handler behind the call. `exact: false` means kubectl would not do
// the same thing, and a note says why; an empty command list means there is no equivalent to offer.

/** One shell word, matching `sh_quote` on the server. */
export function shQuote(s) {
  const t = String(s ?? '');
  return /^[A-Za-z0-9\-_./:=@,]+$/.test(t) ? t : `'${t.replace(/'/g, `'\\''`)}'`;
}

export const AUDIT_NOTE = "kubectl uses your own cluster permissions, and Veyron's audit log will not record the change.";
export const NO_EQUIVALENT = 'kubectl cannot reproduce this faithfully: Veyron does more here than delete one Kubernetes object. Use the console or the API.';

const exact = (commands, ...notes) => ({ commands, exact: true, notes: [...notes, AUDIT_NOTE] });
const partial = (commands, ...notes) => ({ commands, exact: false, notes: [...notes, AUDIT_NOTE] });
const none = () => ({ commands: [], exact: false, notes: [NO_EQUIVALENT] });

const del = (resource, ns, name) => `kubectl delete ${resource} ${shQuote(name)}${ns == null ? '' : ` -n ${shQuote(ns)}`}`;
const object = (resource, ...notes) => (ns, name) => exact([del(resource, ns, name)], ...notes);
const clusterObject = (resource) => (name) => exact([del(resource, null, name)]);

const MACHINES = 'machines.kairon.zyvor.dev';
const machine = (ns, name) => exact([del(MACHINES, ns, name)], 'The controller cleans up after the machine, as it does when Veyron deletes it.');
const cancelMigrationCmd = (ns, _vm, id) =>
  exact(
    [`kubectl patch machinemigrations.kairon.zyvor.dev ${shQuote(id)} -n ${shQuote(ns)} --type=merge -p ${shQuote(JSON.stringify({ spec: { cancel: true } }))}`],
    'Veyron refuses a migration that has already finished; kubectl accepts the patch and nothing happens.',
  );
const fromServer = (result) => result?.command || result?.data?.command || null;

/** Every delete call in api.js, by method name: (arguments, result) to what kubectl would run. */
export const DELETE_COMMANDS = {
  deleteVm: ([ns, name]) => machine(ns, name),
  bulkDeleteVms: ([ns, names], result) => {
    const done = result?.results ? result.results.filter((r) => r.ok).map((r) => r.name) : names;
    return done.length ? mergeShown(done.map((n) => machine(ns, n))) : null;
  },
  deleteContainer: ([ns, name]) => exact([del(MACHINES, ns, name)], 'Veyron refuses a machine that is not a container; kubectl does not check.'),
  deletePod: ([ns, name]) => object('pod')(ns, name),
  deletePvc: ([ns, name]) => object('persistentvolumeclaim')(ns, name),
  deleteBackup: ([id, ns]) =>
    ns && ns !== '—'
      ? object('machinebackups.kairon.zyvor.dev')(ns, id)
      : partial([del('machinebackups.kairon.zyvor.dev', '<namespace>', id)], 'Put the namespace of the backup in place of <namespace>.'),
  deleteBackupSchedule: ([ns, name]) =>
    exact([
      del('machinebackuppolicies.kairon.zyvor.dev', ns, name),
      `kubectl label ${MACHINES} -n ${shQuote(ns)} -l ${shQuote(`veyron.io/backup-schedule=${name}`)} veyron.io/backup-schedule-`,
    ]),
  deleteSnapshot: ([ns, name]) =>
    partial(
      [del('machinesnapshots.kairon.zyvor.dev', ns, name)],
      'This is right only for a disk snapshot. A memory checkpoint is kept on the node with a record in Veyron, and kubectl cannot delete it.',
    ),
  deleteSnapshotSchedule: ([ns, name]) =>
    partial(
      [del('machinesnapshotschedules.kairon.zyvor.dev', ns, name)],
      'Veyron also removes the schedule label from the machine it covered. An older schedule is stored as a ConfigMap, which this does not delete.',
    ),
  deleteNad: ([ns, name]) => object('network-attachment-definitions.k8s.cni.cncf.io')(ns, name),
  deleteTemplate: ([name]) => clusterObject('vmtemplates.veyron.io')(name),
  deleteMachineImage: ([name]) => clusterObject('machineimages.kairon.zyvor.dev')(name),
  deleteInstanceType: ([name, ns = 'default']) => object('machineinstancetypes.kairon.zyvor.dev')(ns, name),
  deleteQuota: ([ns, name]) => exact([del('resourcequota', ns, name)], 'Veyron refuses to delete tenant-quota in a tenant namespace; kubectl does not.'),
  deleteLimitRange: ([ns, name]) => object('limitrange')(ns, name),
  deleteNetworkPolicy: ([ns, name]) => object('machinenetworkpolicies.kairon.zyvor.dev')(ns, `${name}-netpol`),
  cancelMigration: (args) => cancelMigrationCmd(...args),
  cancelVmMigration: (args) => cancelMigrationCmd(...args),
  clearLease: ([ns, name]) =>
    exact([`kubectl annotate ${MACHINES} ${shQuote(name)} -n ${shQuote(ns)} veyron.io/expires-at- veyron.io/lease-action- veyron.io/lease-last-reaped-`]),
  reclaimOrphans: (_args, result) => {
    const gone = (result?.orphans || []).filter((o) => o.deleted);
    if (!gone.length) return null;
    return exact(gone.map((o) => del('persistentvolumeclaim', o.namespace, o.name)), 'These are the claims Veyron found unused and deleted.');
  },
  // The server builds these from the objects it removed or patched.
  deleteApp: (_args, result) => fromServer(result),
  keepApp: (_args, result) => fromServer(result),

  deleteStoredImage: none,
  deleteImageCapture: none,
  deleteExpose: none,
  deleteRdpExpose: none,
  deleteImport: none,
  deleteAtlasSnapshot: none,
  deletePowerSchedule: none,
  deleteDiagnostics: none,
  clearVmEgress: none,
  endVmEgressGrant: none,
  deleteModel: none,
  deleteSandbox: none,
  revokeSession: none,
  revokeScimToken: none,
  revokeApiKey: none,
  revokeComplianceWaiver: none,
  deleteBudget: none,
  deleteUser: none,
  deleteTenant: none,
  deleteGroup: none,
  removeGroupMember: none,
  deleteAutomationRule: none,
  deleteWorkflow: none,
  deleteAutoscalerPolicy: none,
  deleteMachineGroup: none,
  deleteMaintenanceWindow: none,
  deleteRemediationRule: none,
  deleteDiscoverySource: none,
  clearStatusOverride: none,
  deleteDrPlan: none,
  deleteClusterProfile: none,
  removeContentKey: none,
  deleteContentDraft: none,
  deleteClusterBlueprint: none,
  deleteCustomTemplate: none,
  removeGitSource: none,
  deleteChannel: none,
};

export function deleteCommand(method, args, result) {
  const make = DELETE_COMMANDS[method];
  return make ? make(args, result) : null;
}

/** Several calls as one block: commands in order, each note once. */
export function mergeShown(list) {
  return {
    commands: [...new Set(list.flatMap((s) => s.commands || []))],
    yaml: list.map((s) => s.yaml).filter(Boolean).join('---\n') || undefined,
    exact: list.every((s) => s.exact),
    notes: [...new Set(list.flatMap((s) => s.notes || []))],
  };
}

/** What a Copy button puts on the clipboard. */
export const commandText = (s) => (s?.commands || []).join('\n');

// The last thing run, for the panel. One at a time: the newest replaces the one before.
let last = null;
const listeners = new Set();
const emit = () => listeners.forEach((l) => l());

export function showCommand(title, shown) {
  if (!shown) return;
  last = { title, shown };
  emit();
}
export function clearCommand() {
  last = null;
  emit();
}
export const lastCommand = () => last;
export function subscribeCommand(l) {
  listeners.add(l);
  return () => listeners.delete(l);
}
