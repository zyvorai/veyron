// Notification channels: where alerts are sent. The server keeps the secrets (a Kubernetes Secret) and never
// returns them, so the form fields below are write-only.

export const CHANNEL_NOTE =
  'Alerts are sent to every enabled channel at or above its minimum severity, when they fire and when they resolve. '
  + 'Targets must be https and public; an administrator can allow a lab network by setting '
  + 'VEYRON_NOTIFY_ALLOW_PRIVATE_TARGETS=true on the veyron-api deployment. Secrets are stored in the cluster and are never shown again.';

export const KIND_OPTIONS = [
  { value: 'slack', label: 'Slack (incoming webhook)' },
  { value: 'teams', label: 'Microsoft Teams (Workflows or connector URL)' },
  { value: 'pagerduty', label: 'PagerDuty (Events API v2)' },
  { value: 'webhook', label: 'Webhook (signed JSON)' },
  { value: 'smtp', label: 'Email (SMTP)' },
];

export const SEVERITY_OPTIONS = [
  { value: 'info', label: 'Info and above (everything)' },
  { value: 'warning', label: 'Warning and above' },
  { value: 'critical', label: 'Critical only' },
];

const NAME = /^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$/;
const URL_OK = /^https?:\/\/[^\s@]+$/;
const EMAIL = /^[^\s@<>,;"\\]+@[^\s@<>,;"\\]+\.[^\s@<>,;"\\]+$/;

export const nameError = (v) => (NAME.test(String(v).trim()) ? null : 'Use 1-40 lowercase letters, digits and "-", not at the ends');
const urlError = (v) => (URL_OK.test(String(v).trim()) ? null : 'A URL such as https://hooks.example.com/…');
const emailError = (v) => (EMAIL.test(String(v).trim()) ? null : 'An email address');
const emailsError = (v) => {
  const list = splitList(v);
  if (!list.length) return 'At least one address';
  return list.every((a) => EMAIL.test(a)) ? null : 'Comma-separated email addresses';
};
const portError = (v) => (v === '' || (/^[0-9]{1,5}$/.test(String(v).trim()) && Number(v) > 0 && Number(v) < 65536) ? null : 'A port number');

export const splitList = (v) => String(v || '').split(',').map((s) => s.trim()).filter(Boolean);

/** First dialog: which kind, what to call it, and how loud. */
export function basicsFields() {
  return [
    { name: 'kind', label: 'Kind', options: KIND_OPTIONS, defaultValue: 'slack' },
    { name: 'name', label: 'Name (lowercase letters, digits, "-")', validate: nameError },
    { name: 'min_severity', label: 'Send', options: SEVERITY_OPTIONS, defaultValue: 'info' },
  ];
}

/** Second dialog: the settings of one kind. */
export function kindFields(kind) {
  switch (kind) {
    case 'slack':
    case 'teams':
      return [{ name: 'url', label: 'Webhook URL (stored as a secret)', type: 'password', validate: urlError }];
    case 'webhook':
      return [
        { name: 'url', label: 'URL', validate: urlError },
        { name: 'secret', label: 'Signing key (optional, signs each request with HMAC-SHA256)', type: 'password', required: false },
      ];
    case 'pagerduty':
      return [
        { name: 'routing_key', label: 'Routing (integration) key', type: 'password' },
        { name: 'api_url', label: 'Events API URL (optional)', required: false, validate: (v) => (!String(v).trim() || URL_OK.test(String(v).trim()) ? null : 'A URL') },
      ];
    case 'smtp':
      return [
        { name: 'host', label: 'SMTP server' },
        { name: 'port', label: 'Port (blank: 587, or 465 for TLS, 25 for none)', required: false, validate: portError },
        {
          name: 'security',
          label: 'Encryption',
          defaultValue: 'starttls',
          options: [
            { value: 'starttls', label: 'STARTTLS' },
            { value: 'tls', label: 'TLS (implicit)' },
            { value: 'none', label: 'None (lab networks only)' },
          ],
        },
        { name: 'username', label: 'User name (optional)', required: false },
        { name: 'password', label: 'Password (optional, stored as a secret)', type: 'password', required: false },
        { name: 'from', label: 'From address', validate: emailError },
        { name: 'to', label: 'To (comma-separated)', validate: emailsError },
      ];
    default:
      return [];
  }
}

/** Request body for POST /notification-channels. Blank optional fields are left out. */
export function channelBody(basics, form) {
  const body = { name: basics.name.trim(), kind: basics.kind, min_severity: basics.min_severity || 'info' };
  const clean = (v) => String(v ?? '').trim();
  for (const [k, v] of Object.entries(form || {})) {
    if (k === 'to') body.to = splitList(v);
    else if (k === 'port') {
      if (clean(v)) body.port = Number(v);
    } else if (clean(v)) body[k] = clean(v);
  }
  return body;
}

/** One table row for a channel. */
export function mapChannel(c) {
  const failing = c.last_delivery_ok === false;
  let last = 'never';
  if (c.last_delivery_at) last = `${c.last_delivery_ok === false ? 'failed' : 'ok'} ${new Date(c.last_delivery_at).toLocaleString()}`;
  return {
    id: c.name,
    name: c.name,
    kind: c.kind,
    status: !c.enabled ? 'Disabled' : failing ? 'Failing' : 'Enabled',
    minSeverity: c.min_severity,
    target: c.target || '—',
    last,
    error: failing ? c.last_error || '' : '',
    enabled: !!c.enabled,
    secret: !!c.secret_configured,
  };
}

/** What a test result says, in one line. */
export function testSummary(r) {
  if (!r) return '';
  return r.success
    ? `${r.channel}: delivered in ${r.latency_ms} ms (${r.detail})`
    : `${r.channel}: delivery failed. ${r.detail}`;
}

/** The digest as plain text for a dialog: subject, a blank line, then one line per fact. */
export function digestText(r) {
  const d = r?.digest;
  if (!d) return '';
  return `${d.subject}\n\n${(d.lines || []).join('\n')}`;
}

/** What a send did, in one sentence. A digest goes only to channels that accept `info`. */
export function digestSent(r) {
  const n = r?.sent_to ?? 0;
  return n === 0
    ? 'The digest went to no channel. Add or enable one, and check it accepts info.'
    : `Digest sent to ${n} channel${n === 1 ? '' : 's'}. A channel set to warning and above will have skipped it if all is quiet.`;
}
