# Content library, cluster blueprints and git template sync

Verification level: **tested with fakes (in-memory ConfigMap store, fake git fetcher, role matrix), not verified on a live cluster.**
The real `git` subprocess has not been run against a git server.

## What it is

- **Signed bundles imported as drafts.** A bundle is one JSON file (`veyron-content-bundle/v1`): a base64 manifest, a detached
  ed25519 signature over the exact manifest bytes, and the files. The manifest lists every file with its SHA-256 and kind.
- **Cluster blueprints and profiles.** Kept in the cluster (ConfigMaps `veyron-blueprints`, `veyron-profiles`) instead of local
  files. Built-in ones stay in the binary and cannot be changed.
- **Git template sync.** A read-only pull of `templates/` and `blueprints/` from an https git repository, pinned to a commit,
  stored as unsigned drafts.

Nothing imported is ever applied by itself. A draft is a stored, validated record. An Admin can promote a blueprint draft to a
cluster blueprint; applying a blueprint is a separate dry-run-by-default step. Template drafts cannot be promoted (this build has no
server-side template store; the API answers 501) and are kept for review.

## Bundle format and checks

```json
{ "format": "veyron-content-bundle/v1",
  "manifest": "<base64 of {name, version, publisher?, created?, files:[{path, sha256, kind}]}>",
  "signature": {"key_id": "<16 hex>", "algorithm": "ed25519", "value": "<base64, 64 bytes>"},
  "files": {"templates/web.json": "<text>", "blueprints/stack.json": "<text>"} }
```

Template file: `name`, `description`, `cpus` (1-256), `memory`, `disk_size` (+ optional `os_type`, `tags`). Blueprint file: `name`,
`description`, `vms[]` (`name`, `template`, optional `profile`, `cpu`, `memory`, `disk_size`, `depends_on`, `labels`), `tags`.
The key id is the first 16 hex digits of the SHA-256 of the public key.

Import checks, in order: bundle at most 512 KiB, manifest at most 16 KiB, at most 50 files of at most 64 KiB; signature against the
trusted keys; the files are exactly the manifest's files; every digest; every path is `templates/<name>.json` or
`blueprints/<name>.json` with a lowercase name (no `..`, absolute paths, backslashes, nesting, other directories or extensions); every
file's content (unknown fields refused, blueprint validated like a local one, file name equals `name`). One failure refuses the whole
bundle. A signature that does not verify against a trusted key, a bad digest or bad content is always refused.

Trust: **signed** (trusted key), **unsigned**, or **unknown key** (the signature is not checked). An unsigned or unknown-key bundle is
refused unless an Admin sends `allow_unsigned` and types the bundle name as `confirm`. Every import, including refused ones, writes a
SOC audit event. Trusted keys are managed by an Admin (`veyron-content-keys`). Exporting and signing bundles is not built.

## Applying a blueprint

`POST /cluster-blueprints/:name/apply {namespace, prefix?, start?, dry_run (default true), plan_hash?, confirm?}`. A dry run returns the
plan (VM names, templates, sizes, order) and its hash. A real apply needs `dry_run:false`, the hash of the plan the server builds now
(a changed blueprint, template or profile changes the hash and the apply is refused with 409), and the blueprint name typed in
`confirm`. VMs are created in dependency order; dependents of a failed VM are skipped. There is no rollback. The CLI `veyron deploy`
behaves the same: a dry run unless `--apply --plan-hash <h> --confirm <name>`; `--vm-namespace` is where the VMs go and `--namespace`
is the namespace veyron-api runs in.

## Git sources

`POST /git-template-sources {name, url, ref?, allow_private?, confirm?}`. https only, no user name or password, no query string. Loopback,
link-local, private, CGNAT and internal names are refused (same guard as notification channels, checked again at sync time, and the
resolved address is handed to git so DNS cannot change after the check) unless an Admin sets `allow_private` and types the source name.
The first sync pins the commit the ref points to; later syncs fetch exactly that commit (refused if it moved) until `repin`.
`dry_run` fetches and checks only. The fetch runs the `git` binary (shallow, blob-less, no hooks, submodules, redirects or prompts, 60 s
per command, at most 50 MiB fetched). `Dockerfile.deploy` does not install git, so on the current image sync answers 501.

## Routes and roles

| Route | Role |
|---|---|
| GET `/content-library`, `/keys`, `/drafts`, `/drafts/:id`, `/cluster-blueprints[/:name]`, `/cluster-profiles[/:name]`, `/git-template-sources` | ReadOnly |
| POST `/content-library/verify` | Write |
| POST/PUT/DELETE `/cluster-blueprints`, `/cluster-profiles`, POST `/cluster-blueprints/:name/apply` | Write |
| POST/DELETE `/content-library/keys`, POST `/content-library/import`, DELETE `/drafts/:id`, POST `/drafts/:id/promote`, all changes under `/git-template-sources` | Admin |

## CLI

`content-keys`, `content-key-add`, `content-key-remove`, `content-verify`, `content-import`, `content-drafts`, `content-draft-delete`,
`content-draft-promote`, `git-source-list|add|remove|sync`, `blueprint-import-local`. `blueprints`, `blueprint`, `blueprint-create`,
`blueprint-delete` and `deploy` now use the cluster store (and print a hint when old local blueprint files exist; move them with
`blueprint-import-local`). `profiles` and the profile commands still use local files; cluster profiles exist in the API only.
