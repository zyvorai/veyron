// Scheduled backups are Kairon MachineBackupPolicy objects: incremental copies to an S3 bucket.
// A schedule only ever names the Secret that holds the credentials. “Add S3 credentials” creates a new
// labelled Secret; the keys are sent once and never read back.

export const SCHEDULE_NOTE =
  'Kairon copies the disks to your S3 bucket on a schedule. The machine’s namespace needs a Secret with '
  + 'accessKeyId and secretAccessKey and the label kairon.zyvor.dev/backup-credentials=true (an admin can make one '
  + 'with “Add S3 credentials”), and Kairon must be installed with node.cbtBackup.enabled=true. Only machines that '
  + 'boot from an image are covered; Kairon marks this experimental.';

const DURATION = /^([0-9]+d|([0-9]+[hms])+)$/;
const duration = (v) => (DURATION.test(String(v).trim()) ? null : 'Use a time such as 30m, 6h or 1d');
const count = (v) => (/^[0-9]{1,4}$/.test(String(v).trim()) ? null : 'A whole number, 0 or more');

export function scheduleFields(firstMachine = '') {
  return [
    {
      name: 'target',
      label: 'Which machine? (namespace/name)',
      defaultValue: firstMachine,
      validate: (v) => (/^[a-z0-9.-]+\/[a-z0-9.-]+$/.test(v.trim()) ? null : 'Use namespace/name'),
    },
    { name: 'every', label: 'Back up every', defaultValue: '1d', validate: duration },
    { name: 'full', label: 'Full backup every', defaultValue: '7d', validate: duration },
    { name: 'daily', label: 'Daily restore points to keep (0 = keep every backup)', defaultValue: '0', validate: count },
    {
      name: 'endpoint',
      label: 'S3 endpoint URL',
      validate: (v) => (/^https?:\/\/[^@\s]+$/.test(v.trim()) ? null : 'An http(s) URL without credentials in it'),
    },
    { name: 'bucket', label: 'Bucket' },
    { name: 'prefix', label: 'Prefix inside the bucket (optional)', required: false },
    { name: 'secret', label: 'Name of the Secret with the S3 credentials' },
    { name: 'keySecret', label: 'Name of the Secret with an encryption key (optional)', required: false },
  ];
}

export function scheduleBody(form) {
  const [namespace, vm_name] = form.target.trim().split('/');
  const optional = (v) => String(v || '').trim() || undefined;
  return {
    namespace,
    vm_name,
    every: form.every.trim(),
    full_every: form.full.trim(),
    keep_daily: Number(form.daily),
    s3: {
      endpoint: form.endpoint.trim(),
      bucket: form.bucket.trim(),
      prefix: optional(form.prefix),
      credentials_secret: form.secret.trim(),
    },
    encryption_key_secret: optional(form.keySecret),
  };
}

export function retentionText(r) {
  const parts = ['hourly', 'daily', 'monthly'].filter((k) => r?.[k] > 0).map((k) => `${r[k]} ${k}`);
  return parts.length ? parts.join(', ') : 'every backup';
}
