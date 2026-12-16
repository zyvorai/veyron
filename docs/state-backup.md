# Veyron state backup and restore

Export Veyron's own configuration as one JSON file, and restore it later (after a rebuild, or onto a second cluster). It covers what Veyron keeps in ConfigMaps and Secrets in its namespace (`veyron-system`). It does **not** back up VM disks, snapshots or Kubernetes objects outside that namespace: use backups and Velero for those.

## What is in a backup

Only objects on this allow-list, in the Veyron namespace. Anything else (including every other ConfigMap) is ignored on export and refused on restore.

ConfigMaps (label `veyron.io/type` is one of):
`alert-rule`, `autoscaler-policy`, `balancer`, `budget`, `dashboard`, `gitops`, `group`, `import-mapping`, `machine-group`, `notification-channel`, `power-schedule`, `snapshot-schedule`, `tenant`, `webhook`, `workflow`, `automation-rule`, `ai-mcp-servers`; or named `veyron-self-healing-policy`, `veyron-balancer`, `veyron-ai-llm`, `veyron-ai-mcp-servers`.

Never included, even with a matching label: `veyron-balancer-state` (runtime state). Events, SOC records, samples, proposals, migration batches, checkpoints and similar runtime records are not on the list.

Secrets (**only** when asked for and a passphrase is given): label `veyron.io/type` of `notification-channel-secret` or `ai-mcp-servers`; or named `veyron-api-keys` (key records: hashes, never tokens), `veyron-users` (accounts with password hashes), `veyron-ai-llm`, `veyron-ai-mcp-tokens`. Only `Opaque` Secrets. Not included: the session signing key and the API-key pepper, which live outside these objects; a restore onto another cluster therefore keeps working accounts but API keys made there only verify if that cluster has the same pepper.

`GET /api/v1/state-backup` lists what a backup would hold right now (names only) and this allow-list.

## The bundle

```json
{ "manifest": { "format": "veyron-state-backup/v1", "veyron_version": "0.7.0", "created_at": "...",
                "namespace": "veyron-system", "encrypted": true, "includes_secrets": true,
                "objects": [ { "kind": "ConfigMap", "name": "...", "sha256": "..." } ],
                "cipher": { "alg": "AES-256-GCM", "kdf": "argon2id", "m_cost": 19456, "t_cost": 2, "p_cost": 1, "salt": "...", "nonce": "..." } },
  "objects": [ ... ]            // plain bundle
  "ciphertext": "base64..." }  // encrypted bundle (instead of "objects")
```

* Without Secrets the bundle is plain JSON (unless you give a passphrase anyway).
* With Secrets it is always encrypted: AES-256-GCM, key from the passphrase with Argon2id (19 MiB, 2 passes), fresh salt and nonce per export. The whole object list (ConfigMaps too) is sealed, and the manifest is bound to it as associated data, so a changed manifest, a changed object or a wrong passphrase all fail the same way (`wrong passphrase, or the bundle was changed`). The passphrase must be at least 12 characters and cannot be recovered.
* Every object has a SHA-256 in the manifest. On open, a mismatch, an extra object or a missing one is refused (`BUNDLE_TAMPERED`). For a **plain** bundle this detects damage, not a deliberate edit (someone could fix the hashes too); only an encrypted bundle proves who could write it.
* Secrets and the passphrase are never written to the log or the audit trail, and error messages never contain values. The audit event carries counts only.

## Restore

1. **Preview** (`POST /state-backup/preview`, or `veyron state-restore --preview FILE`): opens and verifies the bundle, compares each object with the live one and reports `create`, `update`, `merge`, `unchanged`, `skip-newer` or `skip-protected`, with a `preview_hash`. Nothing is written.
2. **Restore** (`POST /state-backup/restore`, or `veyron state-restore FILE --preview-hash H --confirm`): needs the same bundle, `confirm: true` and the `preview_hash`. The server previews again; if the cluster (or `overwrite`) differs from what you reviewed it answers `409 PREVIEW_CHANGED` and writes nothing.

Rules:

* **Create or update only.** Nothing is deleted. Objects not in the bundle are left alone.
* An object changed in the cluster **after the bundle was taken** is skipped (`skip-newer`) unless `overwrite` is true.
* A live object of the same name that is not part of Veyron's configuration is never touched (`skip-protected`).
* `veyron-api-keys` and `veyron-users` are merged by record, not replaced: records the cluster lacks are added; an API key that already exists keeps its own hash (even with `overwrite`); an existing user is replaced only with `overwrite`.
* Restore is an Admin action and writes a SOC audit event (`state-backup.restore`) with counts only.

## API

All Admin only, including the GET.

| Route | Body | Result |
|---|---|---|
| `GET /state-backup` | | allow-list and the objects a backup would hold |
| `POST /state-backup` | `{ "include_secrets": false, "passphrase": "..." }` | the bundle (JSON, `Content-Disposition: attachment`) |
| `POST /state-backup/preview` | `{ "bundle": {...}, "passphrase": "...", "overwrite": false }` | items, counts, `preview_hash` |
| `POST /state-backup/restore` | preview body plus `"preview_hash"`, `"confirm": true` | `{ "restored": { created, updated, merged, unchanged, skipped, failed } }` |

`include_secrets` without a passphrase is `400 PASSPHRASE`. The bundle limit is the API body limit (10 MiB).

## CLI

```
veyron state-backup -o veyron-state.json
VEYRON_BACKUP_PASS=... veyron state-backup --include-secrets --passphrase-env VEYRON_BACKUP_PASS -o state.json
veyron state-restore --preview state.json            # prints the preview hash
veyron state-restore state.json --preview-hash <hash> --confirm [--overwrite]
```

The passphrase is read from the environment variable named by `--passphrase-env`, or prompted on a terminal. There is no option that takes the passphrase as a value, so it never lands in shell history or the process list. The file is written with mode 0600 and not overwritten unless `--force`. The CLI talks to the cluster through your kubeconfig (like `api-key-*`), so it needs permission to read ConfigMaps and Secrets in `veyron-system`.

## Scheduled backups

Veyron does not schedule backups. Run the CLI from CI or cron and store the file where you keep other backups:

```
0 2 * * *  VEYRON_BACKUP_PASS="$(cat /etc/veyron/backup-pass)" veyron state-backup --include-secrets \
           --passphrase-env VEYRON_BACKUP_PASS --force -o /backups/veyron-$(date +%F).json
```

## Console

Settings > Backup and restore (admin): download a backup (a passphrase prompt appears if you include Secrets), or choose a file, review the preview, and confirm the restore.

## Verification level

Logic is unit-tested against an in-memory cluster (allow-list, encryption round trip, wrong passphrase, tampered bundles, preview and restore rules, API-key merge). The Kubernetes read and write code (`KubeStore`) and the endpoints are not exercised against a live cluster by these tests.
