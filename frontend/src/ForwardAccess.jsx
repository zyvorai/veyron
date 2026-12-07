// A port-forward-backed expose (service_type HostPort) is fixed at machine creation, so the
// Inspector shows where it is reachable instead of an Enable/Disable button.
export function forwardPort(info) {
  if (!info || !info.enabled || info.service_type !== 'HostPort') return null;
  const p = info.ports?.[0];
  return p?.node_port || p?.port || null;
}

export function sshForwardCommand(info) {
  const port = forwardPort(info);
  if (!port || !info.node) return '';
  return `ssh -p ${port} ${info.ssh_user || '<user>'}@${info.node}`;
}

export function ForwardAccess({ info, ssh = false }) {
  const port = forwardPort(info);
  if (!port) return null;
  const cmd = ssh ? sshForwardCommand(info) : '';
  return (
    <span className="ops-hint forward-access">
      Forwarded on node port {port} (set at creation)
      {cmd && (
        <code
          className="forward-cmd"
          title="Click to copy"
          style={{ display: 'block', userSelect: 'all', cursor: 'copy' }}
          onClick={() => navigator.clipboard?.writeText(cmd)}
        >
          {cmd}
        </code>
      )}
    </span>
  );
}
