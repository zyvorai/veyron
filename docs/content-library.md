# Content library, cluster blueprints and git template sync

Verification level: **tested with fakes (in-memory ConfigMap store, fake git fetcher, role matrix), not verified on a live cluster.**
The real `git` subprocess has not been run against a git server.

## What it is

- **Signed bundles imported as drafts.** A bundle is one JSON file (`veyron-content-bundle/v1`): a base64 manifest, a detached
  ed25519 signature over the exact manifest bytes, and the files. The manifest lists every file with its SHA-256 and kind.
- **Cluster blueprints, profiles and custom templates.** Kept in the cluster (ConfigMaps `veyron-blueprints`, `veyron-profiles`,
  `veyron-templates`) instead of local files. Built-in ones stay in the binary and cannot be changed or shadowed.
- **Git template sync.** A read-only pull of `templates/` and `blueprints/` from an https git repository, pinned to a commit,
  stored as unsigned drafts.

Nothing imported is ever applied by itself. A draft is a stored, validated record. An Admin can promote a blueprint, profile or
template draft (a template draft becomes a custom template); applying a blueprint is a separate dry-run-by-default step.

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
`confirm`. VMs are created in dependency order; dependents of a failed VM are skipped. Nothing is rolled back automatically (see
[Rollback of a failed apply](#rollback-of-a-failed-apply)). The CLI `veyron deploy`
behaves the same: a dry run unless `--apply --plan-hash <h> --confirm <name>`; `--vm-namespace` is where the VMs go and `--namespace`
is the namespace veyron-api runs in.

## Rollback of a failed apply

Every real apply writes an **apply record** (ConfigMap `veyron-blueprint-applies`, the last 20 per blueprint, oldest dropped first)
with the name and UID of every machine the apply created, and stamps each machine with the label `veyron.io/blueprint-apply=<apply id>`.
The apply answer carries `applyId`; `GET /cluster-blueprints/:name/applies` lists the records. A create over an existing machine of the
same name fails (the backend uses a plain create, never an apply), and such a machine is not recorded as created.

There is no automatic rollback. When an apply fails in part, an Admin may ask for one as an explicit follow-up:

`POST /cluster-blueprints/:name/apply/:id/rollback {dry_run (default true), plan_hash?, confirm?}`

- The dry run reads the cluster and lists exactly what would be deleted (`will_delete`, name and UID) and what it leaves alone
  (`skipped`, with the reason), plus a plan hash and the phrase to type, `rollback <apply id>`.
- A real run (`dry_run:false`) needs that hash (recomputed now: if the cluster changed, 409) and the typed phrase.
- A machine is deleted only if the live machine of that name still has the UID the apply recorded AND carries this apply's label. It is
  checked again right before the delete, and the delete carries a UID precondition. Anything else is skipped: a machine that existed
  before the apply (even with the same name), one that was deleted and re-created (different UID), one that lost the label, one whose UID
  was not recorded. Nothing outside the record is ever deleted.
- Offered only for an apply that failed and created something, and only once. Every attempt, denied or run, is a SOC audit event
  (`blueprint.rollback`).

CLI: `blueprint-applies BLUEPRINT`, `blueprint-rollback BLUEPRINT APPLY_ID [--apply --plan-hash H --confirm "rollback APPLY_ID"]`; `deploy`
prints the apply id and the follow-up command. Console: Cluster blueprints, after a failed apply the result shows a Roll back button
(Admin), and Applies on each blueprint lists recent applies. Limits: the record is written when the apply finishes, so an API crash
in the middle of an apply leaves no record (the machines still carry the label); the rollback deletes machines, not their snapshots,
backups or other objects made after the apply.

## Custom templates

Built-in templates live in the binary and carry a boot image. The cluster can add **custom templates** (ConfigMap `veyron-templates`, up
to 200): `POST /custom-templates` with a template file's fields (`name`, `description`, `cpus`, `memory`, `disk_size`, optional `os_type`,
`tags`, `image`). The checks are those of a bundle import: unknown fields refused, the same limits. A name that is a built-in template (aliases
included) is refused, and lookups try the built-ins first, so a built-in can never be shadowed.

A custom template without `image` has **no boot image**: a machine made from it gets the stated vCPUs and memory and one blank disk, like a
machine made with no template, so install media or an image has to be attached afterwards. Give it an `image` (a container disk such as
`quay.io/containerdisks/fedora:45`, or a digest-pinned `registry/repo@sha256:<64 hex>`) and the machine boots that image with a data disk of
`disk_size` and the default cloud-init: this is how to add a distribution the built-in catalog does not ship (Arch, Alpine, Oracle Linux,
your own golden image). The reference must be a registry host, a repository and a tag or digest; a URL or a path is refused. `os_type: windows` adds the `os=windows` label.
Machines
made from one carry the label `veyron.io/custom-template=<name>`.

Where they show up: `POST /vms {template}` (a built-in name first, then a custom one), blueprint plans, validation and apply
(`template` in a VM spec), `GET /templates` (custom rows have `custom: true`), `veyron template-list`, and the console's Templates tab
and machine-create picker (marked custom). Promoting a template draft (bundle or git) stores it as a custom template. Every create and
delete is a SOC audit event (`template.create`, `template.delete`); there is no update, delete and create again.
Not built: `veyron create --template <custom name>` on the CLI (it only knows the built-ins; use the API or console), editing in place.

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
| GET `/content-library`, `/keys`, `/drafts`, `/drafts/:id`, `/cluster-blueprints[/:name]`, `/cluster-blueprints/:name/applies`, `/cluster-profiles[/:name]`, `/custom-templates[/:name]`, `/git-template-sources` | ReadOnly |
| POST `/content-library/verify` | Write |
| POST/PUT/DELETE `/cluster-blueprints`, `/cluster-profiles`, POST `/cluster-blueprints/:name/apply`, POST `/cluster-blueprints/:name/validate` (read-only) | Write |
| POST/DELETE `/content-library/keys`, POST `/content-library/import`, POST `/content-library/export`, DELETE `/drafts/:id`, POST `/drafts/:id/promote`, all changes under `/git-template-sources`, POST/DELETE `/custom-templates`, POST `/cluster-blueprints/:name/apply/:id/rollback` (dry run too) | Admin |

## CLI

`content-keys`, `content-key-add`, `content-key-remove`, `content-verify`, `content-import`, `content-drafts`, `content-draft-delete`,
`content-draft-promote`, `template-list|show|create|delete`, `blueprint-applies`, `blueprint-rollback`, `git-source-list|add|remove|sync`, `blueprint-import-local`, `profile-import-local`, `content-export`, `bundle-keygen`, `bundle-sign`. `blueprints`, `blueprint`, `blueprint-create`,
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
