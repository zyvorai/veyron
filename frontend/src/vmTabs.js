// Pure view-models for the Inspector's Guest and Network tabs.

export const GUEST_TIMEOUT_MS = 8000;
export const NA_FILTER_KEY = 'veyron.netaccess.filter';

/** Why a guest read failed, in words the user can act on. */
export function guestProblem(err) {
  if (!err) return null;
  const status = err.status || err.statusCode;
  const msg = String(err.message || err);
  if (status === 501 || status === 404 || /not implemented|not supported/i.test(msg)) {
    return {
      title: 'Guest details need the FluxVM guest agent',
      hint: 'This backend does not report guest runtime data. Enable spec.guestAgent on the Machine and install the QEMU guest agent in the guest.',
    };
  }
  if (/timed out/i.test(msg)) {
    return {
      title: 'The guest did not answer in time',
      hint: 'The machine may still be booting or its guest agent is not running. Retry in a moment.',
    };
  }
  return { title: 'Could not read the guest', hint: msg };
}

/**
 * @param status  guest/status payload ({} when unavailable)
 * @param row     inspector row (status, ip, os)
 * @param error   error thrown by the status call, if any
 */
export function guestViewModel(status, row = {}, error = null) {
  const s = status || {};
  const connected = !!(s.connected || s.guest_agent_connected);
  const running = (s.phase || row.status) === 'Running';
  const problem = connected ? null : guestProblem(error);
  const ip = s.guest_ip || row.ip || null;
  const rows = [
    ['Agent', connected ? 'Connected' : s.agent_enabled === false ? 'Not enabled' : 'Not connected'],
    ['Guest OS', s.guest_os || row.os || null],
    ['Address', ip],
    ['Node', s.node || null],
    ['Runtime', s.guest_runtime && s.guest_runtime !== 'unknown' ? s.guest_runtime : null],
    ['Version', s.version || null],
  ].filter(([, v]) => v);
  let hint = null;
  if (!connected) {
    if (!running) hint = 'Start the VM to read anything from inside the guest.';
    else if (s.agent_enabled === false) hint = 'No guest agent reported by this machine. Enable spec.guestAgent on the Machine and install the QEMU guest agent to get doctor, evidence and metrics.';
    else if (s.reason) hint = `No guest agent reported: ${s.reason}`;
    else hint = 'Doctor, evidence and guest metrics need GuestKit (Linux) or the QEMU guest agent (Windows) running inside the VM.';
  }
  return { connected, running, rows, hint, problem };
}

/**
 * Text for the Guest tab's Filesystems section when there is nothing to list. A missing agent,
 * or a backend error such as "Resource not found", is an expected state, not a failure.
 */
export function filesystemNote(fs, connected, running = true) {
  const reason = String(fs?.reason || '');
  if (!running) return 'Start the machine to read its filesystems.';
  if (fs?.needs_agent || !connected) return 'Needs the guest agent';
  if (!reason || /not found|not implemented|not supported|404|501/i.test(reason)) return 'No filesystem data from the guest agent yet.';
  return reason;
}

/** Used share at which the Guest tab warns that a disk is nearly full. */
export const DISK_FULL_PERCENT = 90;

/**
 * A sentence for the fullest disk at or above DISK_FULL_PERCENT, or ''. A full root disk breaks
 * logging, package installs and cloud-init, and nothing else on the page says so.
 */
export function diskWarning(fs) {
  const rows = fs?.available && Array.isArray(fs.filesystems) ? fs.filesystems : [];
  const pct = (f) => f.used_percent ?? f.usage_percent ?? (f.total_bytes ? (f.used_bytes / f.total_bytes) * 100 : null);
  const full = rows
    .map((f) => ({ mount: f.mountpoint || f.mount_point || f.name || '', pct: pct(f) }))
    .filter((r) => r.pct != null && r.pct >= DISK_FULL_PERCENT)
    .sort((a, b) => b.pct - a.pct)[0];
  if (!full) return '';
  const where = full.mount ? `${full.mount} is` : 'A disk is';
  return `${where} ${Math.round(full.pct)}% full. Free space inside the guest, or create the machine again with a larger root disk.`;
}

const MODE_LABEL = {
  user: 'User-mode NAT',
  tap: 'Bridged (tap)',
  macvtap: 'Bridged (macvtap)',
};

const EGRESS_LABEL = {
  loopback: 'Isolated (loopback only)',
  allowlist: 'Allow-list',
  audit: 'Learning (audit)',
  open: 'Open',
};

/** What a user-mode guest may reach, from the Machine's own egress setting and nothing else. */
function outboundNote(eg) {
  if (!eg) return 'This machine sets no outbound policy, so the node’s default decides what it can reach; this summary does not show that default.';
  if (eg.mode === 'loopback') return 'Its outbound policy is isolated: the guest cannot reach out.';
  if (eg.mode === 'allowlist') {
    return eg.rule_count ? 'The guest can reach only the destinations on its allow-list.' : 'Its allow-list is empty, so the guest cannot reach out.';
  }
  if (eg.mode === 'audit') return 'The guest can reach out; learning mode records what an allow-list would refuse.';
  if (eg.mode === 'open') return 'Its outbound policy is open: the guest can reach out.';
  return 'See its egress policy for what the guest can reach.';
}

/** View-model for the Kairon network summary (GET /vms/:ns/:name/network). */
export function networkViewModel(net) {
  if (!net) return null;
  const mode = net.mode || 'user';
  const node = net.node || null;
  const forwards = (net.forwards || []).map((f) => {
    const proto = String(f.protocol || 'tcp').toUpperCase();
    const host = f.node || node;
    return {
      key: `${f.host_port}-${f.guest_port}-${proto}`,
      label: `${host ? `${host}:` : ''}${f.host_port} → guest ${f.guest_port}`,
      proto,
    };
  });
  const eg = net.egress;
  const egress = eg
    ? {
        label: EGRESS_LABEL[eg.mode] || String(eg.mode),
        rules: eg.rule_count ?? 0,
        managed: eg.mode === 'allowlist',
      }
    : null;
  const flags = [];
  if (net.anti_spoof) flags.push('Anti-spoof');
  if (net.cilium_attach) flags.push('Cilium attach');
  if (net.extra_interfaces) flags.push(`${net.extra_interfaces} extra interface${net.extra_interfaces === 1 ? '' : 's'}`);
  const addrs = (net.guest_ips && net.guest_ips.length ? net.guest_ips : [net.guest_ip]).filter(Boolean);
  return {
    mode,
    modeLabel: MODE_LABEL[mode] || mode,
    nat: !!net.nat || mode === 'user',
    mac: net.mac || null,
    bridge: net.bridge || null,
    address: addrs.length ? addrs.join(', ') : null,
    node,
    forwards,
    egress,
    flags,
    natNote:
      (net.nat || mode === 'user') && !forwards.length
        ? `User-mode NAT with no port forward: nothing can reach the guest from the node. ${outboundNote(eg)}`
        : null,
  };
}
