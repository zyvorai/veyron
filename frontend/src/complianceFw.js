// Compliance frameworks (PCI DSS, HIPAA, SOC 2): how the console words and builds things. Pure, so vitest covers it.

export const FRAMEWORKS = [
  ['pci-dss', 'PCI DSS'],
  ['hipaa', 'HIPAA'],
  ['soc2', 'SOC 2'],
];

export const FW_NOTE =
  'A technical-controls check of what Veyron can read from this cluster. It is not an audit, an assessment or a certification, '
  + 'and a pass does not mean a requirement is met. Controls Veyron cannot check are manual: a person answers them and keeps the evidence. '
  + 'The score counts automated controls only.';

export const VERIFY_NOTE =
  'Not verified against a real assessment: the mapping from each requirement to a check is Veyron’s own reading. '
  + 'The checks are unit tested against fake clusters; see the documentation for what has been run on a live cluster.';

/** Status as shown. Manual and unreadable are never worded as a pass. */
export function statusInfo(control) {
  if (!control) return { label: '—', tone: 'info' };
  if (control.status === 'pass') return { label: 'Pass', tone: 'ok' };
  if (control.status === 'fail') return control.waiver ? { label: 'Waived', tone: 'warn' } : { label: 'Fail', tone: 'err' };
  if (control.status === 'not_applicable') return { label: 'Not applicable', tone: 'info' };
  if (!control.automated) return { label: 'Manual', tone: 'info' };
  return control.dataUnavailable ? { label: 'Could not read', tone: 'warn' } : { label: 'Needs review', tone: 'warn' };
}

export function scoreText(summary) {
  if (!summary) return '—';
  if (summary.score == null) return 'n/a (nothing could be scored)';
  return `${summary.score}%`;
}

/** The two lines under the score: what it is made of, and what it leaves out. */
export function summaryLines(s) {
  if (!s) return [];
  return [
    `Scored over ${s.passed + s.failed} automated control${s.passed + s.failed === 1 ? '' : 's'}: ${s.passed} passed, ${s.failed} failed.`,
    `Not scored: ${s.waived} waived, ${s.notApplicable} not applicable, ${s.unreadable} could not be read, ${s.needsReview} need review. `
      + `${s.manual} manual control${s.manual === 1 ? '' : 's'} need a person and are never passed.`,
  ];
}

const DAY = /^\d{4}-\d{2}-\d{2}$/;

export function waiverFields(control) {
  return [
    { name: 'reason', label: `Why is the failure of ${control} accepted? (at least 10 characters)`, validate: (v) => (String(v).trim().length >= 10 ? null : 'At least 10 characters') },
    { name: 'approver', label: 'Who approved it?', validate: (v) => (String(v).trim() ? null : 'Required') },
    { name: 'expiresAt', label: 'Ends on (YYYY-MM-DD, at most 365 days away)', validate: (v) => (DAY.test(String(v).trim()) ? null : 'Use YYYY-MM-DD') },
  ];
}

export function waiverBody(form, framework, control) {
  return {
    framework,
    control,
    reason: String(form.reason).trim(),
    approver: String(form.approver).trim(),
    expiresAt: String(form.expiresAt).trim(),
  };
}

/** Evidence lines of a control, tagged with the check that read them. */
export function evidenceLines(control) {
  return (control.checks || []).flatMap((c) => (c.evidence || []).map((e) => `${c.check}: ${e}`));
}

export function runFileName(run, ext) {
  return `${run.id}.${ext}`;
}

/** Controls sorted so what needs attention is first. */
export function sortControls(controls) {
  const rank = (c) => {
    const s = statusInfo(c).label;
    return { Fail: 0, 'Could not read': 1, 'Needs review': 2, Waived: 3, Manual: 4, Pass: 5, 'Not applicable': 6 }[s] ?? 7;
  };
  return [...(controls || [])].sort((a, b) => rank(a) - rank(b));
}
