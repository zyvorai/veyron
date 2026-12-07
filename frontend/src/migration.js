// A migration request only creates a MachineMigration; Kairon decides what happens to it.
// These helpers refuse a hopeless request up front and report what Kairon actually said.

export const MIGRATION_POLL_MS = 2000;
export const MIGRATION_POLLS = 10;

/** Ready, schedulable nodes (mapNode rows) other than the one the machine is on. */
export function eligibleTargets(nodes, source) {
  const ready = (nodes || []).filter((n) => n.status === 'Ready' && !n.cordoned);
  if (source && source !== '—') return ready.filter((n) => n.name !== source);
  // Source unknown: one of the ready nodes may be it.
  return ready.slice(1);
}

export const noTargetMessage = (vm) =>
  `Cannot migrate ${vm}: there is no other Ready, schedulable node to move it to. No migration was requested.`;

/** What to tell the user about a MachineMigration object. `settled` means polling can stop. */
export function migrationReport(vm, mig) {
  const phase = mig?.status?.phase || '';
  const why = mig?.status?.message ? `: ${mig.status.message}` : '';
  if (/^(succeeded|completed)$/i.test(phase)) {
    const to = mig.status.targetNode ? ` to ${mig.status.targetNode}` : '';
    return { settled: true, error: false, message: `${vm} migrated${to}` };
  }
  if (/^(blocked|failed|cancell?ed|aborted|error)$/i.test(phase)) {
    return { settled: true, error: true, message: `Migration of ${vm} is ${phase}${why || ': see the Migrations page'}` };
  }
  if (!phase || /^pending$/i.test(phase)) {
    return { settled: false, error: false, message: `Migration of ${vm} was requested but has not started yet${why}. Follow it under Migrations.` };
  }
  return { settled: false, error: false, message: `Migration of ${vm} is ${phase}${why}. Follow it under Migrations.` };
}

/** Poll until the named migration settles, or give up and report its last state. */
export async function followMigration({ vm, id, list, sleep = (ms) => new Promise((r) => setTimeout(r, ms)), polls = MIGRATION_POLLS }) {
  let seen = null;
  for (let i = 0; i < polls; i += 1) {
    const rows = await list().catch(() => null);
    seen = (rows || []).find((m) => (m.metadata?.name || m.name) === id) || seen;
    const report = migrationReport(vm, seen);
    if (report.settled) return report;
    if (i < polls - 1) await sleep(MIGRATION_POLL_MS);
  }
  return migrationReport(vm, seen);
}
