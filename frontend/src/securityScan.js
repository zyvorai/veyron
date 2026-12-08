// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// What the Security findings page may claim, given what the scanner covered.

/** Label of the posture score; a configuration score must not read as a scanned one. */
export const scoreLabel = (scope) => (scope === 'configuration' ? 'configuration score' : 'posture score');

/** A sentence for the page when CVEs were not (all) scanned; null when they were. */
export function scanNotice(scan) {
  if (!scan) return 'The server did not say whether vulnerabilities were scanned.';
  const why = scan.reason ? ` ${scan.reason}.` : '';
  switch (scan.status) {
    case 'completed':
    case 'no_targets':
      return null;
    case 'not_configured':
      return `Vulnerabilities were not scanned.${why}`;
    case 'partial':
      return `Only ${scan.machines_scanned} of ${scan.machines_total} machines were scanned for vulnerabilities, so there is no posture score.${why}`;
    default:
      return `The vulnerability scanner is unavailable, so there is no posture score.${why}`;
  }
}

/** Empty-table title: only a completed scan lets "no findings" cover vulnerabilities. */
export function emptyFindingsTitle(scan) {
  if (scan?.status === 'completed') return 'No findings in configuration or vulnerability scan.';
  if (scan?.status === 'no_targets' || scan?.machines_total === 0) return 'No machines to assess.';
  return 'No configuration findings. Vulnerabilities were not fully scanned.';
}
