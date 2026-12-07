// View-model for the opt-in Gateway API expose ("Via gateway") in Inspector Ops.
// The backend reports `gateway: {available, parent, reason?}` on the expose GETs; an
// expose that is published through a gateway comes back with `type: 'Gateway'`,
// `hostname`, `port` and `route: {accepted, resolved_refs, conditions}`.
// VNC / console is deliberately absent: it always goes through Veyron's authenticated API.

export function gatewayAvailable(info) {
  return info?.gateway?.available === true;
}

export function gatewayActive(info) {
  return !!info && info.enabled !== false && info.type === 'Gateway';
}

/** 'ready' | 'pending' | 'blocked' from the route's Accepted / ResolvedRefs conditions. */
export function gatewayRouteState(info) {
  const r = info?.route;
  if (!r) return 'pending';
  if (r.accepted === 'False' || r.resolved_refs === 'False') return 'blocked';
  if (r.accepted === 'True' && r.resolved_refs === 'True') return 'ready';
  return 'pending';
}

/** First failing condition message, for a tooltip. */
export function gatewayProblem(info) {
  const c = (info?.route?.conditions || []).find((x) => x.status === 'False');
  return c ? c.message || c.reason || c.type : '';
}

export function gatewayEndpoint(info) {
  if (!info?.hostname && !info?.port) return '';
  return info.port ? `${info.hostname || '?'}:${info.port}` : info.hostname;
}

export function gatewayLabel(info) {
  if (!gatewayActive(info)) return '';
  const ep = gatewayEndpoint(info);
  return `Gateway${ep ? ` ${ep}` : ''} (${gatewayRouteState(info)})`;
}

/** Why the 'Via gateway' option is not offered ('' when it is). */
export function gatewayUnavailableHint(info) {
  if (gatewayAvailable(info)) return '';
  return info?.gateway?.reason || '';
}

export function gatewayExposeBody(proto, route = 'tcp') {
  const body = { enabled: true, service_type: 'ClusterIP', via_gateway: true };
  if (route === 'tls') body.gateway_route = 'tls';
  if (proto === 'ssh') body.ports = [{ port: 22, target_port: 22 }];
  return body;
}
