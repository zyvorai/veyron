// Plain-words helpers for the Netra and Paqtra pages.

/** The API answers 502 with this text when Netra runs without its optional Hubble flow source. */
export const isHubbleDisabled = (msg) => /hubble integration is disabled/i.test(String(msg ?? ''));

/** What to say instead of an error banner when Hubble is simply off; '' for every other message. */
export const hubbleOffNotice = (msg) =>
  isHubbleDisabled(msg)
    ? 'Hubble flow data is turned off in the Netra settings, so flow summaries are not available. Netra standalone eBPF observability is still active.'
    : '';

/** Detail line for an empty Paqtra 'Recent flows' list; explains it when ingest is running. */
export function recentFlowsEmpty({ status, onlyDropped }) {
  if (onlyDropped) return 'No dropped flows in the store.';
  const rate = status?.flows_per_second;
  if (status?.hubble_connected && typeof rate === 'number' && rate > 0) {
    return `Hubble is ingesting about ${rate.toFixed(1)} flows/s, but none are listed yet; they appear once indexed. Refresh in a moment.`;
  }
  return 'Paqtra returned no flows.';
}
