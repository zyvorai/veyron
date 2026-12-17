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
SOC audit event. Trusted keys are managed by an Admin (`veyron-content-keys`). Bundles are exported by the server unsigned and signed on the client (see below).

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
per command, at most 50 MiB fetched). Both `Dockerfile` (alpine, the image `deploy-remote.sh` builds) and `Dockerfile.deploy` install git; the alpine build fails if git or its https helper is missing. An image built without git still answers 501. The real git path has not been run against a real server yet.

## Routes and roles

| Route | Role |
|---|---|
| GET `/content-library`, `/keys`, `/drafts`, `/drafts/:id`, `/cluster-blueprints[/:name]`, `/cluster-profiles[/:name]`, `/git-template-sources` | ReadOnly |
| POST `/content-library/verify` | Write |
| POST/PUT/DELETE `/cluster-blueprints`, `/cluster-profiles`, POST `/cluster-blueprints/:name/apply`, POST `/cluster-blueprints/:name/validate` (read-only) | Write |
| POST/DELETE `/content-library/keys`, POST `/content-library/import`, POST `/content-library/export`, DELETE `/drafts/:id`, POST `/drafts/:id/promote`, all changes under `/git-template-sources` | Admin |

## CLI

`content-keys`, `content-key-add`, `content-key-remove`, `content-verify`, `content-import`, `content-drafts`, `content-draft-delete`,
`content-draft-promote`, `git-source-list|add|remove|sync`, `blueprint-import-local`, `profile-import-local`, `content-export`, `bundle-keygen`, `bundle-sign`. `blueprints`, `blueprint`, `blueprint-create`,
`blueprint-delete` and `deploy` now use the cluster store (and print a hint when old local blueprint files exist; move them with
`blueprint-import-local`). `profiles`, `profile`, `profile-create`, `profile-edit` and `profile-delete` use the cluster store too (hint and `profile-import-local` for old local files).

## Editing and validating a blueprint

`PUT /cluster-blueprints/:name` replaces a cluster blueprint (built-in ones cannot be changed). Every replace writes a SOC audit event with
the actor and a short digest of the content before and after. `POST /cluster-blueprints/:name/validate {namespace?, blueprint?}` runs the
checks of an apply's dry run (structure, dependencies, every template and profile it names) on the stored blueprint or on a definition in
the body, and returns `valid`, `problems` and the plan; it creates and stores nothing. CLI: `blueprint-edit NAME --description ... |
--from-file FILE`, `blueprint-validate FILE`. The console has Edit (a JSON editor with Validate and Save) and Validate on each cluster
blueprint, and a Profiles tab with create, edit and delete.

## Export and signing

`POST /content-library/export {name, version, publisher?, blueprints[], profiles[]}` (Admin) assembles an UNSIGNED bundle of the chosen
cluster blueprints and profiles (built-in ones are not exported) with a manifest of per-file SHA-256. Profiles travel as `profiles/<name>.json`
and import as profile drafts; an Admin can promote them. The server holds no signing key and signs nothing. Signing is done on the
client:

```
veyron bundle-keygen --out key.pem          # writes the private key (mode 0600, refuses to overwrite); prints only the public key
veyron --namespace veyron-system content-export my-pack --version 1.0.0 --blueprint web --out my-pack.json
veyron bundle-sign my-pack.json --key key.pem --out my-pack.signed.json
veyron --namespace veyron-system content-key-add --public-key <printed key> --label me   # on the importing cluster
```

`bundle-sign` signs the exact manifest bytes the verifier checks and refuses a key file readable by others. The private key is never sent
to the server, stored in a ConfigMap or Secret, printed or logged. The console's Export tab downloads the unsigned bundle with this note.
A test covers export, signing with a generated key, verification, import as drafts and promotion on a second (fake) cluster.
