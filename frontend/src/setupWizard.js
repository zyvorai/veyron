/** Pure step logic for the first-run wizard (kept out of the component so it can be tested). */

export const STEPS = [
  { id: 'welcome', title: 'Welcome', skippable: false },
  { id: 'check', title: 'Check this server', skippable: false },
  { id: 'organization', title: 'Your organisation', skippable: true },
  { id: 'admin', title: 'Create the admin', skippable: false },
  { id: 'backup', title: 'Backups', skippable: true },
  { id: 'image', title: 'First operating system', skippable: true },
  { id: 'machine', title: 'Create your first machine', skippable: true },
  { id: 'done', title: 'Done', skippable: false },
];

export const stepIndex = (id) => STEPS.findIndex((s) => s.id === id);

/** The server answers `organization | admin | backup | finish | done`; map it to a screen. */
export function resumeIndex(serverStep) {
  switch (serverStep) {
    case 'organization':
      return stepIndex('organization');
    case 'admin':
      return stepIndex('admin');
    case 'backup':
      return stepIndex('backup');
    case 'finish':
      return stepIndex('image');
    case 'done':
      return stepIndex('done');
    default:
      return 0;
  }
}

/** Show the wizard only when the server says setup is not finished. Unknown means no wizard. */
export const shouldShowSetup = (status) => !!status && status.completed === false;

/** The admin account is created once; going back or forward steps over it afterwards. */
export function nextIndex(i, progress = {}) {
  let n = Math.min(i + 1, STEPS.length - 1);
  if (STEPS[n].id === 'admin' && progress.admin) n += 1;
  return Math.min(n, STEPS.length - 1);
}

export function prevIndex(i, progress = {}) {
  let n = Math.max(i - 1, 0);
  if (STEPS[n].id === 'admin' && progress.admin) n -= 1;
  return Math.max(n, 0);
}

/** No Back on the first screen, right after the admin exists, or on the last screen. */
export function canGoBack(i, progress = {}) {
  if (i <= 0 || STEPS[i].id === 'done') return false;
  if (STEPS[i - 1].id === 'admin' && progress.admin) return false;
  return true;
}

export const canSkip = (i) => !!STEPS[i]?.skippable;

/** Whole-number percentage for the progress bar (Welcome is 0, Done is 100). */
export const progressPercent = (i) => Math.round((Math.max(0, Math.min(i, STEPS.length - 1)) / (STEPS.length - 1)) * 100);

/** Red checks block Continue; amber ones only warn. */
export const checksBlock = (checks) => (checks || []).some((c) => c.status === 'fail');

/** Same rules as the server, so people see every problem at once. The server still decides. */
export function adminErrors({ username = '', password = '', confirm = '' } = {}) {
  const e = {};
  const u = username.trim();
  if (!u) e.username = 'Choose a username.';
  else if (u.length > 32) e.username = 'Use 32 characters or fewer for the username.';
  else if (u.startsWith('.') || u.includes('..') || !/^[\p{L}\p{N}._-]+$/u.test(u)) {
    e.username = 'Use only letters, numbers, dots, dashes and underscores, and do not start with a dot.';
  }
  if ([...password].length < 8) e.password = 'The password needs at least 8 characters.';
  else if (!password.trim()) e.password = 'The password cannot be only spaces.';
  else if (password.toLowerCase() === u.toLowerCase()) e.password = 'The password cannot be the same as the username.';
  if (password !== confirm) e.confirm = 'The two passwords do not match.';
  return e;
}

/** A friendly 0-4 meter. Length matters most; mixing character types helps. */
export function passwordStrength(pw = '') {
  const len = [...pw].length;
  if (len === 0) return { score: 0, label: '' };
  let score = 0;
  if (len >= 8) score += 1;
  if (len >= 12) score += 1;
  if (/[a-z]/.test(pw) && /[A-Z]/.test(pw)) score += 1;
  if (/\d/.test(pw) && /[^A-Za-z0-9]/.test(pw)) score += 1;
  if (len < 8) score = Math.min(score, 1);
  const label = ['Too short', 'Weak', 'Okay', 'Good', 'Strong'][score] || 'Weak';
  return { score, label: len < 8 ? 'Too short' : label };
}

/** Typed codes are forgiving: case and the dash do not matter. Eight letters or digits. */
export const normalizeCode = (s = '') => s.replace(/[\s-]/g, '').toUpperCase();
export const codeLooksComplete = (s) => /^[A-Z0-9]{8}$/.test(normalizeCode(s));
/** Group while typing: 4F7K92QD becomes 4F7K-92QD. */
export function formatCode(s = '') {
  const n = normalizeCode(s).slice(0, 8);
  return n.length > 4 ? `${n.slice(0, 4)}-${n.slice(4)}` : n;
}

/** Backup destinations in plain words. */
export const BACKUP_CHOICES = [
  { id: 'none', label: 'No backups yet', hint: 'You can turn them on later. Machines are not protected until you do.' },
  { id: 'disk', label: 'A disk on this server', hint: 'Simple, but a backup on the same server will not survive losing the server.' },
  { id: 's3', label: 'Cloud storage (S3)', hint: 'Amazon S3 or any S3-compatible storage. Best protection.' },
  { id: 'nfs', label: 'Network storage (NFS)', hint: 'A shared folder on another machine in your network.' },
];

/** Tone for a backup test result: only `ok` is green. */
export const testTone = (status) => (status === 'ok' ? 'ok' : status === 'failed' ? 'fail' : 'warn');
