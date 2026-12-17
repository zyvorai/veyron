# Compliance frameworks: PCI DSS, HIPAA, SOC 2

Veyron checks the cluster against a list of controls for PCI DSS, HIPAA and SOC 2, shows which controls it checked and which need a person, scores the checked ones, keeps the history and exports it. CIS and NIST SP 800-190 scores on the Compliance page are separate and unchanged.

**This is a technical-controls check. It is not an audit, an assessment or a certification, and a pass does not mean a requirement is met.** Every report, export and screen says so.

## What is real, and what is not

| Part | State | Verified |
|---|---|---|
| 14 automated checks over what Veyron can read (see below) | built | unit tests for every check against fake clusters, including the unreadable and empty cases; **not run against a live cluster** |
| Three frameworks as lists of controls (automated and manual) | built | catalog tests; **the mapping from a requirement to a check is Veyron's own reading, not an official crosswalk, and was not reviewed by a QSA, a HIPAA assessor or a SOC 2 auditor** |
| Manual controls with guidance | built | never passed; tests for every framework |
| Score over automated controls, manual count shown apart | built | unit tests |
| Run history in ConfigMaps (newest 20 per framework, size capped) | built | unit tests with an in-memory store; **ConfigMap reads and writes were not run against a real API server** |
| JSON and CSV export | built | unit tests (CSV formula defusing, one row per control) |
| Waivers (reason, approver, expiry, audit event) | built | unit tests; role matrix test through the real router |
| CLI `compliance-run`, `compliance-report`, `compliance-waive`, `compliance-frameworks` | built | unit tests; honesty test for an unknown framework and for no cluster |
| Console page Security > Compliance frameworks | built | vitest on the wording and calls; **not looked at in a browser** |
| Scheduled runs | **not built** | run on demand from the console or CLI |
| Reading anything inside guests (patch state, anti-malware, MFA at the identity provider, KMS) | **not built** | those controls are manual |
| ISO 27001, GDPR, NIST 800-53 | **not built** | `compliance-run --framework iso27001` says "not implemented" |

## Results

Each control ends in one of four results.

* **pass**: every check behind the control passed.
* **fail**: at least one check failed. The evidence says what was read and what was wrong, and the remediation says what to change.
* **manual**: a person must answer it. This covers controls with no automated check (listed with guidance on what to verify and keep as evidence), automated controls whose data could not be read (`dataUnavailable`, "Could not read" in the console), and automated controls whose check says it needs review (for example retention that lives in a SIEM Veyron cannot read). A manual control is never counted as a pass or as a fail.
* **not_applicable**: nothing in the cluster for the check to judge (no Machines, no Ingress, no active API keys). It is left out of the score. A framework whose controls are all not applicable or manual has no score (`null`, shown as n/a), never 0 and never 100.

A control with several checks fails if any check fails, is manual if any is unreadable or needs review, and passes if the rest pass or do not apply.

## Score

`score = passed / (passed + failed)` over automated controls, in percent, rounded down. Not in the score: waived failures, not applicable controls, controls that could not be read, controls that need review, and all manual controls. The summary lists each count, so a high score over three controls next to forty manual ones is visible as that.

## The checks

| Check | Reads | Fails when |
|---|---|---|
| `encryption-at-rest` | Machines, PVCs, StorageClasses | a Machine's PVC sits on a StorageClass whose parameters do not declare encryption (`encrypted: "true"`, a KMS key id, a disk encryption set). Manual when a Machine has only a node-local boot disk or its claim cannot be found. Encryption below the StorageClass (LUKS on the node) is not visible. |
| `rbac-cluster-admin` | ClusterRoleBindings | a non-`system:` subject is bound to `cluster-admin` |
| `rbac-wildcard` | ClusterRoles | a non-`system:` role other than `cluster-admin` allows every verb on every resource of every API group |
| `audit-chain` | Veyron's audit log | the hash chain does not verify. Manual when no chained events exist. |
| `audit-retention` | Veyron's audit log, export status | the local log reaches back less than the required days and no export backend is configured. With an export backend it is manual: how long the SIEM keeps events is not readable. |
| `siem-forwarding` | export backends | none is configured, or a configured one's last push failed |
| `tls-ingress` | Ingresses | an Ingress has no `tls` section. Only Ingress objects are read. |
| `sso-configured` | this API's OIDC settings | OIDC is not configured. SSO on does not show MFA is enforced. |
| `api-key-hygiene` | API key metadata (never a token or hash) | an active key never expires or lives over 365 days |
| `backup-recency` | Machines, MachineBackups | a Machine has no successful backup in the last 48 hours. Velero backups are not read. |
| `network-policy` | Machines, NetworkPolicies | a namespace with Machines has no NetworkPolicy. Whether the policy is strict enough is not judged. |
| `egress-restricted` | Machines | a user-mode Machine has open outbound access |
| `secrets-handling` | Machine cloud-init files and commands, container env | a line looks like a literal secret (`password=...`, a private key block). A pattern match: a clean result proves nothing, and values are never printed or stored, only the place. |
| `image-provenance` | Machine image settings | a Machine boots without a pinned digest or fetches its image without TLS verification. Signatures are not checked. |

Every check reads the whole cluster (all namespaces). A source that fails to read (permissions, API error) makes its checks manual with the error shown; it never reads as "none found".

## Frameworks

`veyron compliance-frameworks --framework pci-dss` lists every control, which are automated, and the guidance for the manual ones. Requirement numbers follow the public text of PCI DSS v4.0, the HIPAA Security Rule (45 CFR 164.308-316) and the 2017 SOC 2 Trust Services Criteria (Security, Availability, Confidentiality; Processing Integrity and Privacy are not listed). Check them against the version you are held to. Two choices to know about:

* PCI DSS 10.5.1 asks 12 months of audit history; HIPAA 164.316(b)(2)(i) asks 6 years for required documentation, which Veyron applies to the audit trail as a conservative reading. SOC 2 sets no number, so SOC 2 has no retention check.
* The backup window is 48 hours for every framework. The standards set no number.

## API

| Route | Role | |
|---|---|---|
| `GET /compliance/frameworks`, `GET /compliance/frameworks/:id` | read-only | the frameworks with their latest run; the controls with their checks and guidance |
| `POST /compliance/runs` `{"framework":"pci-dss"}` | write | read the cluster, evaluate, store, return the run |
| `GET /compliance/runs?framework=&limit=` | read-only | run headers, newest first |
| `GET /compliance/runs/:id[?format=csv]` | read-only | one stored run as JSON or CSV |
| `GET /compliance/waivers[?framework=]` | read-only | waivers with `active` |
| `POST /compliance/waivers` | admin | record a waiver |
| `DELETE /compliance/waivers/:id` | admin | revoke it |

An unknown framework is answered 400 with "not implemented". Everything is also under `/api/v1/veyron/`.

## Storage and audit

* Runs: ConfigMap `veyron-compliance-runs-<framework>` in Veyron's namespace (`veyron.io/type=compliance-runs`), newest first, at most 20 and under 800 KB; older runs are dropped. A corrupt record is an error, never read as an empty history.
* Waivers: ConfigMap `veyron-compliance-waivers` (`veyron.io/type=compliance-waivers`). Expired waivers stay listed for 90 days.
* Writes go through one lock in the API process. Veyron runs as a single API instance; with two replicas two writers could overwrite each other's history.
* SOC audit events (hash chained, shown on the SOC and Audit pages): `compliance.run` (framework, run id, score, counts), `compliance.waiver.create` (control, expiry, approver, reason) and `compliance.waiver.revoke`. A refused request writes none.

## Waivers

A waiver accepts a failing automated control. It needs a reason of at least 10 characters, an approver, and an end date between now and 365 days away; one active waiver per control. Manual controls cannot be waived (they have no result). While active, the control stays **fail** in the report, carries the waiver (approver, expiry, reason) and moves from the failed count to the waived count, so it leaves the score but not the report. When it expires the failure counts again and the control shows the expired waiver id.

```
veyron --namespace veyron-system compliance-waive --framework soc2 --control CC6.6 \
    --reason 'Egress filtered at the perimeter firewall' --approver ciso@example.com --expires 2027-03-01          # shows what it would do
veyron --namespace veyron-system compliance-waive ... --apply                                                      # records it
veyron --namespace veyron-system compliance-waive --list
veyron --namespace veyron-system compliance-waive --revoke wv-... --apply
```

Veyron does not verify that the approver exists or approved; the field is a record. The audit event names who made the request.

## CLI

```
veyron --namespace veyron-system compliance-run --framework pci-dss            # run, store, print (--exit-code fails on unwaived failures)
veyron --namespace veyron-system compliance-run --framework hipaa -o csv
veyron --namespace veyron-system compliance-report --framework pci-dss         # newest stored run
veyron --namespace veyron-system compliance-report --framework pci-dss --format csv > pci.csv
veyron --namespace veyron-system compliance-report --framework pci-dss --history
veyron --namespace veyron-system compliance-report --run-id cr-pci-dss-1781234567890
```

`--namespace` must be the namespace veyron-api runs in. The old per-VM `compliance-report <vm>` was removed (it printed a fresh per-VM report and could not store one); `compliance-check <vm>` for a single VM is unchanged.

## RBAC

None added. Everything read is covered by the existing ClusterRole (namespaces, PVCs, StorageClasses, ClusterRoles and bindings, NetworkPolicies, Ingresses, Machines, MachineBackups, ConfigMaps in Veyron's namespace). Secrets are never read; API key metadata comes through the key store, never a token or hash.

## Console

Security > Compliance frameworks: one tab per framework, the score and what it excludes, the controls (automated or manual, with evidence, remediation and guidance), Run check now (write), JSON and CSV download, waivers (admin) and history.
