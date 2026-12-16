# Time Machine: the cluster flight recorder

A recorder inside `veyron-api` takes a compact picture of the fleet every few minutes and keeps it for
seven days, so an operator can ask "what did the cluster look like at 03:10, and what changed since".
It is read-only: nothing here changes a machine.

## What is recorded

Per frame:

- each machine: phase, node, vCPU and memory (as applied, else as requested), condition summary
  (`Type=Status`), container restart count, health score (the same score as `machine-health`);
- each node: Ready or not, number of machines;
- the Kubernetes events seen since the previous frame: every event about a Machine or a Node, and every
  Warning (message cut to 160 characters, at most 100 per frame).

Not recorded: CPU or memory use over time, video or screen content. Numbers over time belong to the
Prometheus source (the utilisation pages use it when `VEYRON_PROMETHEUS_URL` is set); this page does not
duplicate them.

Health scores wobble (snapshot age is part of them), so a new score is stored only when the grade changes or
the score moves by 10 or more. A reconstructed score can therefore be a few points stale.

## How it is stored, and the caps

Frames are stored in ConfigMaps in the namespace veyron-api runs in, `veyron-timeline-<seq>` (label
`veyron.io/type=timeline`, JSON under `chunk.json`), the same store the SOC events use. No new permission is
needed beyond the ConfigMap and Event/Node access the API already has.

- The first frame in a chunk is a full picture; the following frames are diffs against the previous frame, so a
  quiet cluster costs a few dozen bytes per frame.
- A chunk is closed at 600 000 bytes (under the 1 MiB object limit, with room for JSON escaping) or after six
  hours, whichever comes first. The next frame starts a new chunk with a full picture, so dropping old chunks never
  breaks reconstruction.
- Retention `VEYRON_TIMELINE_RETENTION_HOURS` (default 168, seven days): whole chunks whose newest frame is older
  are deleted, so history can reach back up to six hours further than the retention.
- Hard size cap `VEYRON_TIMELINE_MAX_BYTES` (default 8 MiB, minimum 1 000 000): when the chunks together exceed it
  the oldest are deleted. The newest chunk is never deleted.
- A single full picture larger than one chunk (a fleet of many thousands of machines) is not stored: it is logged
  and shows as a gap, not truncated.
- `VEYRON_TIMELINE_INTERVAL_SECS` (default 300): seconds between frames; `0` disables the recorder.

Only the replica holding the scheduler Lease (the one the snapshot scheduler uses; `VEYRON_SCHEDULER_LEASE_DISABLED`
and `VEYRON_SCHEDULER_LEASE_NAMESPACE` apply) records.

## Gaps are never filled in

A stretch longer than two intervals with no frame (API pod down, recorder disabled, Machines or Nodes could not be
read, lease held elsewhere) is a gap. `GET /timeline/at` inside a gap returns `status: "gap"` with the frames on
either side and no fleet state. `diff` compares only frames that exist: if `from` falls in a gap it starts at the
first frame after it, if `to` falls in one it stops at the last frame before it, and says so in `notes`. A change that
happened inside a gap shows in the machine history as `after_gap: true`, dated when it was first seen.

`diff` compares two frames (the start and the end), so a machine that stopped and started again inside the range shows
no change there; the machine history lists every frame-to-frame change.

## API (ReadOnly)

Times are RFC 3339, unix seconds, `now`, or a span back from now (`90m`, `2h`, `1d`, `1w`). Every answer has a
`recorder` block (frames, first and last frame, retention, a sentence saying how long the recording is).

| Route | Answer |
|---|---|
| `GET /timeline/frames?from&to&limit` | frame list (time, full or diff, counts, gap before) and the gaps in the range |
| `GET /timeline/at?time=` | the fleet at that moment, or `gap` / `before_history` / `empty` with why |
| `GET /timeline/diff?from&to` | machines created, deleted, phase changed, moved node, resized, restarted; node added, removed, Ready changed; events; gaps |
| `GET /timeline/machines/:ns/:name?from&to` | that machine's changes, events and gaps (404 with the recorder summary if never seen) |

## CLI

```
veyron --namespace veyron-system timeline-diff --from 2h --to now
veyron --namespace veyron-system timeline-at 2026-12-20T03:10:00Z
veyron --namespace veyron-system timeline-machine web-1 --from 1d     # or NAMESPACE/NAME
```

`--namespace` is the namespace veyron-api runs in (where the recording lives). The CLI reads the ConfigMaps
directly with your kubeconfig. `-o json|yaml` for scripts.

## Console

Infrastructure > Time Machine: the recording summary (how long it has been running, or why it is empty), a range
picker with the gaps shaded, the diff list, a slider to see the fleet at any recorded moment, and a per-machine
history drawer (click a machine).

## Verification

Frame diffing, chunking under the size limit, retention and size trimming, gap detection and at/diff/history
reconstruction are unit-tested against an in-memory store with explicit times (including a forced worst case where
every machine changes every frame). The Kubernetes reads and ConfigMap writes (`KubeStore`, `collect`, the worker)
compile and use the same patterns as the SOC store but were not exercised against a live cluster in this change.
