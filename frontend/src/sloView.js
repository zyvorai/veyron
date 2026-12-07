/* Copyright 2026 Zyvor AI Labs · https://zyvor.dev
 * SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 */
// Row text for the SLOs page. The API measures one moment, and sends null for anything it cannot know.

const DASH = '—';
const num = (v) => (v == null || !Number.isFinite(Number(v)) ? null : Number(v));

/** The server already rounds (down), so print the value as sent: 99.95 must not become 100. */
export const percentText = (v) => (num(v) == null ? DASH : `${num(v)}%`);

/** A budget figure: percent of the error budget, saying so when it is overspent. */
export function budgetText(v, overspent) {
  if (num(v) == null) return DASH;
  return overspent ? `${num(v)}% (overspent)` : `${num(v)}%`;
}

export const burnText = (v) => (num(v) == null ? DASH : `${num(v)}×`);

export function machinesText(o) {
  return num(o?.eligible_machines) == null ? DASH : `${o.available_machines} of ${o.eligible_machines}`;
}

export function excludedText(excluded) {
  const parts = [
    [excluded?.stopped, 'stopped'],
    [excluded?.paused, 'paused'],
    [excluded?.deleting, 'being deleted'],
  ].filter(([n]) => n > 0);
  return parts.map(([n, label]) => `${n} ${label}`).join(', ');
}

/** What was left out of the measurement, and why there may be no number at all. */
export function scopeNote(o) {
  const left = excludedText(o?.excluded);
  const parts = [];
  if (o?.eligible_machines === 0) parts.push('No machine is meant to be running, so availability cannot be measured.');
  else parts.push('Only machines that are meant to be running count.');
  if (left) parts.push(`Not counted: ${left}.`);
  return parts.join(' ');
}

/** Highest current burn rate, or null when nothing could be measured. */
export function worstBurn(burn) {
  const rates = (burn || []).map((b) => num(b.burn_rate)).filter((v) => v != null);
  return rates.length ? Math.max(...rates) : null;
}

/** Objectives below target right now, or null when none could be measured. */
export function breachedCount(objectives) {
  const measured = (objectives || []).filter((o) => num(o.current) != null);
  if (!measured.length && (objectives || []).length) return null;
  return measured.filter((o) => o.status !== 'met').length;
}
