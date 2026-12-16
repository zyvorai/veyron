// Closed-loop remediation: helpers for the console page. The server enforces every rule (kill switch,
// limits, protected machines, allow-list); these build requests and word things. Mock-only: the logic is
// tested against a fake cluster and a fake clock, not verified on hardware.

export const REMEDIATION_NOTE =
  'Mock-only: tested against a fake cluster and a fake clock. Not verified on hardware.';

export const REMEDIATION_CONFIRM = 'ENABLE REMEDIATION';

export const REMEDIATION_WARNING =
  'Live mode lets the engine restart and start machines on its own when a rule matches. It never deletes, '
  + 'fences or migrates, never touches protected machines or namespaces, and stops by itself after repeated '
  + 'failures. The big switch turns it off at once.';

const ENGINE = {
  off: ['Off', 'err', 'The engine does nothing. An Admin has to turn it on.'],
  'dry-run': ['Dry run', 'warn', 'Rules are checked and what the engine would do is recorded. Nothing is changed.'],
  live: ['Live', 'ok', 'Rules that match act on their own, within the limits.'],
  tripped: ['Tripped', 'err', 'The circuit breaker switched the engine off after repeated failures.'],
};

export function engineInfo(state) {
  const [label, tone, hint] = ENGINE[state] || [state || 'Unknown', 'info', ''];
  return { label, tone, hint };
}

const OUTCOME = {
  taken: ['Done', 'ok'],
  failed: ['Failed', 'err'],
  would_do: ['Would do', 'info'],
  proposed: ['Proposed', 'info'],
  skipped: ['Skipped', 'warn'],
  verified: ['Helped', 'ok'],
  engine: ['Engine', 'err'],
};

export function outcomeInfo(outcome) {
  const [label, tone] = OUTCOME[outcome] || [outcome, 'info'];
  return { label, tone };
}

const WHY = {
  protected: 'Protected',
  not_applicable: 'Does not apply',
  cooldown: 'Cooldown',
  rate_machine: 'Machine limit',
  rate_global: 'Hourly limit',
  max_concurrent: 'Too many at once',
  dry_run: 'Dry run',
  approval: 'Needs approval',
  breaker: 'Circuit breaker',
  no_improvement: 'Did not help',
  improved: 'Helped',
  acted: 'Acted',
  action_failed: 'Action failed',
  propose_failed: 'Proposal failed',
};

export const whyLabel = (code) => WHY[code] || code || '';

/** The form for going live: typed confirmation. Dry run needs none. */
export function enableFields() {
  return [
    {
      name: 'confirm',
      label: `Type ${REMEDIATION_CONFIRM} to confirm`,
      placeholder: REMEDIATION_CONFIRM,
      validate: (v) => (String(v).trim() === REMEDIATION_CONFIRM ? null : `Type exactly: ${REMEDIATION_CONFIRM}`),
    },
  ];
}

export const enableBody = (mode, form) =>
  (mode === 'live' ? { mode, confirm: String(form?.confirm || '').trim() } : { mode });

/** The rule as the API takes it, with the switch flipped. */
export const toggledRule = (row, enabled) => ({ ...row.rule, enabled });

export function engineLine(engine) {
  if (!engine) return '';
  const bits = [];
  bits.push(engine.last_tick ? `Last pass ${engine.last_tick}` : 'No pass yet');
  bits.push(`${engine.actions_last_hour ?? 0} action(s) in the last hour`);
  if (engine.awaiting_verification) bits.push(`${engine.awaiting_verification} awaiting a check`);
  if (engine.consecutive_failures) bits.push(`${engine.consecutive_failures} failure(s) in a row`);
  return `${bits.join(' · ')}.`;
}
