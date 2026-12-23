// What the create form would do, as text: the POST body, a `veyron create` command and a curl call.
// Pure functions of the form values, so the App, the copy buttons and the tests share one definition.
import { mergeCloudConfig } from './cloudConfig.js';
import { sizeFields } from './instanceTypes.js';

/** Quote one shell word with single quotes; plain words (letters, digits, `_@%+=:,./-`) stay bare. */
export function shellQuote(s) {
  const t = String(s ?? '');
  if (t !== '' && /^[A-Za-z0-9_@%+=:,./-]+$/.test(t)) return t;
  return `'${t.replace(/'/g, `'\\''`)}'`;
}

/** Body for POST /api/v1/vms from the create form's values. */
export function buildCreateBody({ name, template, size, instanceType, cpus, memory, boot, catalogImage, iso, diskSize, sshKey, cloudConfig }) {
  const body = { name, template: template || undefined, namespace: 'default', start: true };
  Object.assign(body, sizeFields({ instanceType, cpus, memory }));
  if (size && size !== '10 Gi' && size !== '10Gi') body.disk_size = String(size).replace(/\s+/g, '');
  if (diskSize) body.disk_size = diskSize;
  if (boot === 'catalog' && catalogImage) body.image = { name: catalogImage };
  if (boot === 'iso' && iso) body.iso = iso;
  const ci = mergeCloudConfig(cloudConfig, sshKey);
  if (ci) body.cloud_init = ci;
  return body;
}

/**
 * `veyron create` for the same machine. Only flags the CLI has: no flag takes a catalog image, an ISO,
 * an instance type name or inline cloud-init, so those become `notes` (comment lines above the command).
 * `instanceSize` ({ cpus, memory }) lets an instance type be written as the cpus and memory it stands for.
 */
export function createCliCommand(values, instanceSize) {
  const body = buildCreateBody(values);
  const notes = [];
  const parts = ['veyron', 'create', shellQuote(body.name || '<name>')];
  if (body.template) parts.push('--template', shellQuote(body.template));
  let { cpus, memory } = body;
  if (body.instance_type) {
    if (instanceSize?.cpus && instanceSize?.memory) ({ cpus, memory } = instanceSize);
    else notes.push(`Size ${body.instance_type} has no CLI flag; add --cpus and --memory.`);
  }
  if (cpus) parts.push('--cpus', shellQuote(cpus));
  if (memory) parts.push('--memory', shellQuote(memory));
  if (body.disk_size) parts.push('--disk-size', shellQuote(body.disk_size));
  if (body.image) notes.push(`The catalog image "${body.image.name}" has no CLI flag; create from the console or the API.`);
  if (body.iso) notes.push(`The install ISO "${body.iso}" has no CLI flag; create from the console or the API.`);
  if (body.cloud_init) notes.push('The cloud-init (SSH key, first-boot config) is not included: put it in a cloud-init file and add --cloud-init FILE.');
  const command = parts.join(' ');
  return notes.length ? `${notes.map((n) => `# ${n}`).join('\n')}\n${command}` : command;
}

/** curl for POST /api/v1/vms with the same JSON body. Credentials are placeholders, never real values. */
export function createCurlCommand(values) {
  const json = JSON.stringify(buildCreateBody(values));
  return [
    'curl -sS -X POST "$VEYRON_URL/api/v1/vms"',
    '  -H "X-API-Key: $VEYRON_API_KEY"',
    "  -H 'Content-Type: application/json'",
    `  -d ${shellQuote(json)}`,
  ].join(' \\\n');
}
