// Which power buttons a Machine's inspector shows, and which of those can work right now.
// Pure so the rules are testable: vmActions(phase, flags) -> { [action]: { visible, enabled, why } }.

const POWER = ['start', 'stop', 'restart', 'pause', 'unpause'];
export const POWER_ACTIONS = POWER;

const BUSY = /^(pending|starting|provisioning|installing|stopping|migrating|terminating|scheduling|scheduled|waitingforvolume)/;

/** Collapse a raw status string into one of: running, paused, halted, busy, error, deleting, unknown. */
export function phaseKind(phase, flags = {}) {
  if (flags.deleting) return 'deleting';
  const p = String(phase || '').replace(/[\s…._-]/g, '').toLowerCase();
  if (p.startsWith('deleting')) return 'deleting';
  if (p === 'running' || p === 'ready') return 'running';
  if (p.startsWith('paus')) return 'paused';
  if (p === 'halted' || p === 'stopped' || p === 'shutoff' || p === 'succeeded') return 'halted';
  if (BUSY.test(p)) return 'busy';
  if (p === 'error' || p === 'failed' || p === 'crashloopbackoff' || p === 'errorunschedulable') return 'error';
  return 'unknown';
}

const hide = { visible: false, enabled: false, why: '' };
const on = { visible: true, enabled: true, why: '' };
const off = (why) => ({ visible: true, enabled: false, why });

/** `flags.pending` (e.g. "Restarting…"): a request is in flight, so no power action may be sent. */
export function vmActions(phase, flags = {}) {
  const kind = phaseKind(phase, flags);
  const out = Object.fromEntries(POWER.map((a) => [a, { ...hide }]));
  switch (kind) {
    case 'running':
      Object.assign(out, { stop: on, restart: on, pause: on });
      break;
    case 'paused':
      Object.assign(out, { stop: on, unpause: on, restart: off('Unpause the machine first') });
      break;
    case 'halted':
      Object.assign(out, {
        start: on,
        restart: off('The machine is stopped; start it instead'),
        pause: off('Only a running machine can be paused'),
      });
      break;
    case 'busy':
      Object.assign(out, {
        stop: off('Busy: the machine is changing state'),
        restart: off('Busy: the machine is changing state'),
        pause: off('Busy: the machine is changing state'),
      });
      break;
    case 'error':
      Object.assign(out, { start: on, stop: on, restart: on, pause: off('Only a running machine can be paused') });
      break;
    case 'deleting':
      Object.assign(out, {
        stop: off('The machine is being deleted'),
        restart: off('The machine is being deleted'),
        pause: off('The machine is being deleted'),
      });
      break;
    default:
      Object.assign(out, { start: on, stop: on, restart: on, pause: off('Only a running machine can be paused') });
  }
  if (flags.pending) {
    for (const a of POWER) if (out[a].visible) out[a] = off(`${flags.pending} wait for it to finish`);
    // A later Stop wins over a restart or resize, so it stays available.
    if (/^(Restarting|Resizing)/.test(flags.pending)) out.stop = on;
  }
  return out;
}

/** Why a Machine has no screen to open right now, or '' when Console can be tried. A stopped, deleting or
 *  not-yet-started (Pending) Machine has none; one that is booting or in an error state may still be worth a try. */
export function consoleBlock(phase, flags = {}) {
  if (flags.pending) return `${flags.pending} wait for it to finish`;
  const kind = phaseKind(phase, flags);
  if (kind === 'halted') return 'The machine is stopped; start it to open its screen';
  if (kind === 'deleting') return 'The machine is being deleted';
  // Not running yet: there is no screen to attach to until the guest has started.
  if (/^(pending|provisioning|scheduling|scheduled|waitingforvolume)/.test(String(phase || '').replace(/[\s…._-]/g, '').toLowerCase())) {
    return 'The machine is still starting; the console opens once it is running';
  }
  return '';
}
