/** Row mappers and fixed wording for the Tenants and groups page. Pure, so they are tested without a browser. */

export const tenancyNote = {
  tenant:
    'Adding a tenant also creates the namespace tenant-<name> with a ResourceQuota. Deleting a tenant removes the record only; the namespace and quota stay.',
  roles: 'The server enforces three roles. There are no custom roles: a role you could define but the server ignores would grant nothing.',
  group: 'A group lists console accounts. Its role is recorded for reference and is not applied: each account keeps its own role.',
  engine:
    'Plan-only: rules and workflows are stored and shown here, but this build has no executor. No trigger is evaluated and no step is run.',
};

export const tenantQuota = (t) => ({
  id: t.id.trim(),
  display_name: t.id.trim(),
  owner: t.owner.trim(),
  owner_email: t.email.trim(),
});

export function tenantRows(list) {
  return (list || []).map((t) => ({
    id: t.id,
    name: t.id,
    owner: t.owner || '—',
    email: t.owner_email || '—',
    namespaces: (t.namespaces || []).join(', ') || '—',
    quota: `${t.cpu_quota} CPU, ${t.memory_quota}, ${t.max_vms} machines`,
  }));
}

export function groupRows(list) {
  return (list || []).map((g) => ({
    id: g.name,
    name: g.name,
    members: (g.members || []).join(', ') || '—',
    role: g.role || '—',
  }));
}

const triggerName = (t) => (typeof t === 'string' ? t : t && typeof t === 'object' ? Object.keys(t)[0] : '—');

/** Rules and workflows. `engine` always shows what the server says; nothing is claimed to have run. */
export function automationRows(list) {
  return (list || []).map((r) => ({
    id: r.name,
    name: r.name,
    trigger: triggerName(r.trigger),
    template: r.template || '—',
    steps: Array.isArray(r.steps) ? r.steps.length : 0,
    state: r.enabled === false ? 'Disabled' : 'Enabled',
    engine: r.engine === 'plan-only' || r.executed === false ? 'Plan-only (not executed)' : r.engine || '—',
  }));
}
