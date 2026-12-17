// Status page builder: the editor's draft, forms and preview wording. Pure, so vitest covers it.

export const PUBLIC_NOTE =
  'The public page shows only: the title and description, each component’s name, status and last update, and each incident’s title, text, status and last update. '
  + 'Machine, group and tenant names, namespaces, addresses, override reasons and admin names are never shown. A component shows its source name only if you tick that for it.';

export const OFF_NOTE = 'The page is off. Until an admin publishes it, the public addresses answer 404.';

export const STATUSES = ['operational', 'degraded', 'partial_outage', 'major_outage', 'maintenance'];
export const INCIDENT_STATUSES = ['investigating', 'identified', 'monitoring', 'resolved'];
export const SOURCE_KINDS = ['machine', 'group', 'tenant'];

const LABELS = {
  operational: ['Operational', 'ok'],
  degraded: ['Degraded performance', 'warn'],
  partial_outage: ['Partial outage', 'err'],
  major_outage: ['Major outage', 'err'],
  maintenance: ['Under maintenance', 'warn'],
  unknown: ['Status unavailable', 'info'],
  investigating: ['Investigating', 'err'],
  identified: ['Identified', 'err'],
  monitoring: ['Monitoring', 'warn'],
  resolved: ['Resolved', 'ok'],
};
export const statusInfo = (s) => {
  const [label, tone] = LABELS[s] || LABELS.unknown;
  return { label, tone };
};

const opts = (list, label = (v) => v) => list.map((v) => ({ value: v, label: label(v) }));

export const emptyDraft = () => ({ title: '', description: '', components: [], incidents: [] });

/** The editable part of a stored page. Overrides, who/when stamps and `enabled` are the server's. */
export function draftFromPage(page) {
  if (!page) return emptyDraft();
  return {
    title: page.title || '',
    description: page.description || '',
    components: (page.components || []).map((c) => ({
      id: c.id,
      name: c.name,
      source: { kind: c.source?.kind || 'machine', namespace: c.source?.namespace || '', name: c.source?.name || '' },
      exposeSource: !!c.exposeSource,
    })),
    incidents: (page.incidents || []).map((i) => ({
      id: i.id,
      title: i.title,
      body: i.body || '',
      status: i.status,
      componentIds: [...(i.componentIds || [])],
    })),
  };
}

export const draftBody = (d) => ({
  title: d.title.trim(),
  description: d.description.trim(),
  components: d.components.map((c) => ({
    id: c.id || '',
    name: c.name.trim(),
    source: { kind: c.source.kind, namespace: c.source.kind === 'machine' ? c.source.namespace.trim() : '', name: c.source.name.trim() },
    exposeSource: !!c.exposeSource,
  })),
  incidents: d.incidents.map((i) => ({
    id: i.id || '',
    title: i.title.trim(),
    body: i.body.trim(),
    status: i.status,
    componentIds: i.componentIds,
  })),
});

export const sameDraft = (a, b) => JSON.stringify(draftBody(a)) === JSON.stringify(draftBody(b));

export const sourceText = (c) =>
  c.source.kind === 'machine' ? `machine ${c.source.namespace}/${c.source.name}` : `${c.source.kind} ${c.source.name}`;

const DNS = /^[a-z0-9]([a-z0-9.-]{0,61}[a-z0-9])?$/;
const dnsError = (v) => (DNS.test(String(v).trim()) ? null : 'Lowercase letters, digits, "-" or "."');
const nameError = (v) => (String(v).trim().length >= 1 && String(v).trim().length <= 60 ? null : '1 to 60 characters');

export function componentFields(c) {
  return [
    { name: 'name', label: 'Public name', defaultValue: c?.name || '', validate: nameError },
    { name: 'kind', label: 'Source', type: 'select', options: opts(SOURCE_KINDS), defaultValue: c?.source.kind || 'machine' },
    { name: 'namespace', label: 'Namespace (machine sources only)', defaultValue: c?.source.namespace || '', required: false },
    { name: 'source', label: 'Machine, group or tenant name', defaultValue: c?.source.name || '', validate: dnsError },
    { name: 'expose', label: 'Show the source name publicly?', type: 'select', options: opts(['no', 'yes']), defaultValue: c?.exposeSource ? 'yes' : 'no' },
  ];
}

/** The id the server would derive from a name, so incidents can point at a component before it is saved. */
export function slugId(name) {
  const s = String(name || '').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 40).replace(/-+$/, '');
  return s || 'component';
}

export function componentFromForm(form, prev) {
  const kind = form.kind;
  if (kind === 'machine' && !String(form.namespace || '').trim()) throw new Error('A machine source needs its namespace');
  return {
    id: prev?.id || slugId(form.name),
    name: form.name.trim(),
    source: { kind, namespace: kind === 'machine' ? String(form.namespace).trim() : '', name: form.source.trim() },
    exposeSource: form.expose === 'yes',
  };
}

export function incidentFields(i, components = []) {
  const names = (i?.componentIds || []).map((id) => components.find((c) => c.id === id)?.name).filter(Boolean);
  return [
    { name: 'title', label: 'Title', defaultValue: i?.title || '', validate: (v) => (String(v).trim().length <= 80 ? null : 'At most 80 characters') },
    { name: 'body', label: 'Text shown publicly', defaultValue: i?.body || '', required: false },
    { name: 'status', label: 'Status', type: 'select', options: opts(INCIDENT_STATUSES, (v) => statusInfo(v).label), defaultValue: i?.status || 'investigating' },
    { name: 'affects', label: 'Affected components (public names, comma-separated)', defaultValue: names.join(', '), required: false },
  ];
}

/** Names typed in the form back to component ids; a name that matches nothing is an error. */
export function resolveAffected(text, components) {
  const out = [];
  for (const raw of String(text || '').split(',').map((s) => s.trim()).filter(Boolean)) {
    const c = components.find((x) => x.name.toLowerCase() === raw.toLowerCase() || x.id === raw);
    if (!c) throw new Error(`No component named "${raw}"`);
    if (!out.includes(c.id)) out.push(c.id);
  }
  return out;
}

export function incidentFromForm(form, prev, components) {
  return {
    id: prev?.id || '',
    title: form.title.trim(),
    body: String(form.body || '').trim(),
    status: form.status,
    componentIds: resolveAffected(form.affects, components),
  };
}

export function overrideFields() {
  return [
    { name: 'status', label: 'Status to show', type: 'select', options: opts(STATUSES, (v) => statusInfo(v).label), defaultValue: 'maintenance' },
    { name: 'reason', label: 'Why (kept with your name; not shown publicly)', defaultValue: '', validate: (v) => (String(v).trim().length <= 200 ? null : 'At most 200 characters') },
    { name: 'minutes', label: 'Minutes until it ends (blank: until cleared)', defaultValue: '', required: false, validate: (v) => (!String(v).trim() || /^\d+$/.test(String(v).trim()) ? null : 'A whole number of minutes') },
  ];
}

export const overrideBody = (form) => ({
  status: form.status,
  reason: form.reason.trim(),
  expiresInMinutes: String(form.minutes || '').trim() ? Number(form.minutes) : null,
});

export function overrideText(o) {
  if (!o) return '';
  const end = o.expiresAt ? `, ends ${o.expiresAt}` : ', until cleared';
  return `${statusInfo(o.status).label} by ${o.by} at ${o.at}${end}. Reason: ${o.reason}`;
}

export function publishPrompt(preview, title) {
  const warn = (preview.warnings || []).map((w) => `Warning: ${w}`);
  return {
    title: 'Publish the status page to the world?',
    message: [
      'Anyone with the address can read it without signing in. It shows the components, statuses and incidents in the preview, and nothing else.',
      ...warn,
      `Type the page title to confirm: ${title}`,
    ].join('\n\n'),
  };
}

export function previewHeadline(p) {
  if (!p) return '';
  const n = p.public?.components?.length || 0;
  return `${p.public?.title || 'Untitled'}: ${statusInfo(p.public?.overall).label}, ${n} component${n === 1 ? '' : 's'}`;
}

/** Why Save or Preview is not possible yet, or null. */
export function draftProblem(d) {
  if (!d.title.trim()) return 'Give the page a title';
  if (d.components.length === 0) return 'Add at least one component';
  return null;
}
