// Helpers for the API keys panel: form values to the request body, key to its summary line.

export const ROUTE_GROUPS = ['vms:read', 'vms:write', 'backups', 'network', 'storage', 'costs'];

export const splitList = (v) => String(v || '').split(',').map((s) => s.trim()).filter(Boolean);

export function keyRequest(v) {
  return {
    name: v.name.trim(),
    role: v.role,
    expires_in_days: Number(v.days),
    scopes: splitList(v.scopes),
    route_groups: splitList(v.groups),
  };
}

// Unknown groups are caught here so the form can say so before the server does.
export function groupsError(v) {
  const bad = splitList(v).filter((g) => !ROUTE_GROUPS.includes(g));
  return bad.length ? `Unknown group: ${bad.join(', ')}. Use ${ROUTE_GROUPS.join(', ')}` : null;
}

export function keySummary(k) {
  return [
    k.role,
    k.status,
    k.scopes?.length ? k.scopes.join(', ') : 'all namespaces',
    k.route_groups?.length ? `routes: ${k.route_groups.join(', ')}` : 'all routes',
    k.expires_at ? `expires ${k.expires_at.slice(0, 10)}` : 'no expiry',
    k.pepper_matches === false ? 'cannot be verified with the current server secret: revoke and recreate' : '',
  ].filter(Boolean).join(' · ');
}
