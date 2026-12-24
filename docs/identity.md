<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Identity: single sign-on button, sessions and SCIM

[Docs home](README.md) · [Single sign-on (bearer tokens)](sso.md) · [API](api.md) · [Console coverage](console-coverage.md)

Three things, all server-side and all in Settings > Sign-in and provisioning:

| Feature | What it does | Verification level |
|---|---|---|
| **Sign in with your provider** | A button on the console sign-in page: OIDC authorization code flow with PKCE, brokered by the API | Unit-tested against a fake provider on loopback. Browser sign-in verified against [Haven](#signing-in-with-haven) (ES256) on 2026-12-19; no other real provider has been tried. |
| **Sessions** | List who is signed in, from where; revoke one, all of one user's, or everyone (emergency) | Unit tests plus the in-process router test with an in-memory ConfigMap store. Not run against a live cluster. |
| **SCIM 2.0** | Your provider creates, updates and disables users and pushes groups | Unit tests plus the router test. **Not verified against Okta, Entra ID or any real provider.** |

No WebAuthn or MFA here: that is a later slice. Where the provider offers MFA, it applies at the provider.

## Sign in with your provider

Set these on the API (the same `VEYRON_OIDC_*` family the bearer-token check in [sso.md](sso.md) uses):

| Variable | Meaning |
|---|---|
| `VEYRON_OIDC_ISSUER` | Required. The ID token's `iss` must equal it exactly. |
| `VEYRON_OIDC_CLIENT_ID` | Required. The ID token's `aud` must contain it (and `azp` must equal it when there are several audiences). |
| `VEYRON_OIDC_CLIENT_SECRET` | Optional (a public client leaves it out). Server side only: never sent to the browser, never logged. Surrounding whitespace, including the newline at the end of a file, is removed when it is read, so `kubectl create secret generic ... --from-file=VEYRON_OIDC_CLIENT_SECRET=./veyron.secret` works. |
| `VEYRON_OIDC_REDIRECT_URIS` | Required. Comma-separated allow-list, exact match, for example `https://veyron.example.com/api/v1/auth/sso/callback`. `https` only, except `localhost`. Register the same URL at the provider. SSO stays off if this is missing or any entry is invalid. |
| `VEYRON_OIDC_AUTHORIZATION_URL`, `VEYRON_OIDC_TOKEN_URL`, `VEYRON_OIDC_JWKS_URL` | Optional when the provider publishes `/.well-known/openid-configuration` under the issuer (then discovered, and cached for an hour). Explicit values win. |
| `VEYRON_OIDC_PROVIDER_NAME` | Button label: "Sign in with *Name*". Default `SSO`. |
| `VEYRON_OIDC_SCOPES` | Scopes requested at the provider, separated by spaces or commas. Default `openid profile email` (unchanged). Must include `openid`, otherwise the default is used. Add `groups` where the provider only releases the claim for that scope. |
| `VEYRON_OIDC_ROLE_CLAIM` | Claim holding groups. Default `groups`. May be any claim that carries a string or a list of strings, for example a custom claim the provider derives. |
| `VEYRON_OIDC_GROUP_ADMIN`, `_WRITE`, `_READONLY` | Exact group names (case-insensitive, comma-separated) for each role. Defaults `veyron-admins,cluster-admins`, `veyron-write,veyron-editors`, `veyron-readonly,veyron-viewers`. |
| `VEYRON_OIDC_ROLE_MAP` | Optional JSON group-to-role map (see [sso.md](sso.md)); only its `*` grants apply to a console session. With a map set, a caller who matches nothing is denied. |
| `VEYRON_OIDC_DEFAULT_ROLE` | Role for a caller whose groups match nothing. Default `readonly` (least privilege). `deny` refuses them. |
| `VEYRON_OIDC_SESSION_TTL_SECS` | Session length, 300 to 86400, default 86400. |

The server also needs `VEYRON_JWT_ISSUER` and a session signing key (the same ones password sign-in uses). The sign-in page shows
the button only when `GET /api/v1/auth/sso/config` says `enabled` (public, no secrets).

How the flow stays safe:

- **PKCE (S256), state and nonce.** The login endpoint seals them into a short-lived `veyron_sso` cookie (AES-256-GCM under a key derived
  from the session secret; `HttpOnly`, `SameSite=Lax`, `Secure` on https, ten minutes, scoped to `/api/v1/auth/sso`). The verifier is not
  readable in the cookie.
- **CSRF on the callback.** `state` in the URL is compared, in constant time, to the one in this browser's cookie. A callback that this
  browser did not start has no matching cookie and is refused.
- **Redirect URIs** come only from the allow-list. The post-sign-in target (`return=`) must be a console path: `//host`, other
  schemes, backslashes, encoded slashes, dot segments and control characters fall back to `/console/`. There is no open redirect.
- **ID token**: RS256 (RSA key) or ES256 (EC P-256 key) signature against the provider's JWKS. The token's `alg` must be one the chosen
  key allows by its own `kty`, `crv`, `alg` and `use` (an `enc` key never signs; an RSA key never verifies ES256 and the reverse); any other
  algorithm, including `none` and HMAC, is refused (keys are cached
  ten minutes and refetched at most every 30 seconds when a token names an unknown `kid`), `iss`, `aud`/`azp`, `exp` and `nbf` (60 s
  leeway) and `nonce` are all checked. Provider error bodies are never echoed or logged; the console only sees short codes.
- **Identity** is the verified e-mail, else `preferred_username`, else `sub`.
- **Role**: from the group claim, plus groups pushed over SCIM for that user. Unmatched: the default role (read-only) or none.
- The token reaches the browser in the URL fragment (never sent to a server), and the console removes it from the address bar at once.
  The session is recorded and revocable like any other.
- The login and callback share the login rate limit (peer address only).

A SCIM-disabled user cannot sign in. A user the provider has not pushed over SCIM can (just-in-time), with the role their groups give.

## Signing in with Haven

[Haven](https://github.com/zyvorai/zyvor-haven) (`haven-idp`) signs its ID tokens with ES256, which Veyron verifies since #319
(see [supported algorithms](sso.md#supported-signing-algorithms)). Haven's discovery document lists only `ES256` in
`id_token_signing_alg_values_supported`, and Veyron accepts that.

Haven sign-in needs Veyron 0.7.1 or newer; 0.7.0 and older refuse Haven's ES256 ID tokens. The 0.7.1 release binary has it (and `VEYRON_OIDC_SCOPES`, and trims the client secret); the `0.7.1` image is built from the same tag.

Tested on 2026-12-19 (Veyron built from `main` at `b4cd435`, Haven `main`, Ubuntu 24.04 VM, k3s): a browser sign-in with Haven's ES256 ID
token succeeded for three users, sessions were recorded, and the roles below were enforced by the API. Earlier an ignored test
(`haven_live_es256_id_token_verifies`) checked a live `haven-idp dev` ID token. On 2026-12-20 the **v0.7.1 release binary** (darwin-arm64, checksum verified) signed in against `haven-idp dev` (realm `demo`, Haven `main`): the ID token header was `alg: ES256`, the `veyron_group` claim mapped the user to `admin` with `VEYRON_OIDC_ROLE_CLAIM=veyron_group`, and `/api/v1/auth/sessions` answered 200 with the new session. That run used a stub Kubernetes API, so session storage on a real cluster was covered only by the 2026-12-19 test. Not tested: the published container image itself, a production Haven, other ES256 providers.

1. Register the client in Haven. The client is **confidential** (Veyron exchanges the code on the server), id `veyron`, PKCE S256:

   ```bash
   haven-idp client create --product veyron --base-url https://veyron.example.com \
     --url https://haven.example.com --admin-realm platform --realm platform --secret-file ./veyron.secret
   ```

   **The redirect URI that must be registered is the callback `https://veyron.example.com/api/v1/auth/sso/callback`**, not `/console`
   (Veyron sends the browser to `/console` only after it has signed you in). The Haven preset used for the 2026-12-19 test registered
   `<base>/console`; if yours does too, add the callback URL to the client's redirect URIs (Haven's Admin API or console). Until then Haven
   refuses the sign-in because the redirect URI does not match a registered one.

2. Set these on the Veyron API:

   ```
   VEYRON_OIDC_ISSUER=https://haven.example.com/realms/platform
   VEYRON_OIDC_CLIENT_ID=veyron
   VEYRON_OIDC_CLIENT_SECRET=<contents of veyron.secret>
   VEYRON_OIDC_REDIRECT_URIS=https://veyron.example.com/api/v1/auth/sso/callback
   VEYRON_OIDC_PROVIDER_NAME=Haven
   ```

   A trailing newline in the secret file is harmless: Veyron trims the secret when it reads it. (Before this was fixed, a copy with a newline
   made the provider answer `invalid_client`; keep it in mind for other products, for example Kairon's dashboard needs a release that trims too.)

   The authorization, token and JWKS URLs are discovered from `<issuer>/.well-known/openid-configuration`; set `VEYRON_OIDC_AUTHORIZATION_URL`,
   `VEYRON_OIDC_TOKEN_URL` and `VEYRON_OIDC_JWKS_URL` (`.../protocol/openid-connect/auth`, `/token`, `/certs`) only if discovery is not reachable
   from the Veyron pod. `VEYRON_JWT_ISSUER` and a session signing key are needed as for any sign-in. `VEYRON_OIDC_AUDIENCE=veyron` is only
   used by the API bearer-token check, not by this sign-in (which always requires the client id in `aud`).

3. Roles: **there is no `groups` claim by default, so everyone is read-only until you add a role claim.** Veyron reads the claim named by
   `VEYRON_OIDC_ROLE_CLAIM` (default `groups`) from the **ID token**. Haven puts `groups` in the ID token only when the client is listed in
   `HAVEN_IDP_GROUPS_CLAIM_CLIENTS` (for example `platform/veyron`) **and** the sign-in asks for the `groups` scope. Veyron asks for `openid profile email`
   unless you set `VEYRON_OIDC_SCOPES`, so a plain Haven sign-in carries no groups and every user gets the default role (`readonly`, or no
   access with `VEYRON_OIDC_DEFAULT_ROLE=deny`). Groups pushed over SCIM still apply. Haven's access tokens carry `realm_access.roles`, which Veyron
   does not read. Two ways to get roles:

   - **Verified workaround: a Haven claim mapping.** Give the `veyron` client a rule that emits a custom claim `veyron_group` from the user's Haven
     groups (a mapped claim is released with the `profile` scope, which Veyron already asks for), and point Veyron at it
     (see Haven's [claim-mapping.md](https://github.com/zyvorai/zyvor-haven/blob/main/docs/claim-mapping.md)):

     ```json
     "claimMappings": [
       {"claim": "veyron_group", "from": "group", "match": "veyron-admins", "value": "veyron-admins", "priority": 100},
       {"claim": "veyron_group", "from": "group", "match": "editors",       "value": "editors",       "priority": 50}
     ]
     ```

     ```
     VEYRON_OIDC_ROLE_CLAIM=veyron_group
     ```

     With Veyron's default group names (`veyron-admins` admin, `veyron-editors` write) adjust the emitted values or set
     `VEYRON_OIDC_GROUP_ADMIN` / `_WRITE` / `_READONLY` to match. Result on 2026-12-19: the admin user got `admin` (200 on `/api/v1/auth/sessions`),
     the editor `write` and the viewer `readonly` (403 on `/api/v1/auth/sessions`; the viewer's `DELETE` of a VM was 403).
   - **Ask for the `groups` scope** with `VEYRON_OIDC_SCOPES="openid profile email groups"` and list the client in
     `HAVEN_IDP_GROUPS_CLAIM_CLIENTS`. Not run end to end; the workaround above is the one that was.

## Sessions

Every token Veyron issues at sign-in (password or SSO) carries a session id. The record (user, role, how, when, expiry, peer address,
user agent) lives in ConfigMap `veyron-sessions`; the token itself is never stored or shown. A token with no live record is rejected:

- `GET /api/v1/auth/sessions`: active and recently revoked sessions (Admin).
- `DELETE /api/v1/auth/sessions/:id`: end one.
- `POST /api/v1/auth/sessions/revoke-user` `{"user": "name"}`: end all of one user's (name matched case-insensitively).
- `POST /api/v1/auth/sessions/revoke-all`: **dry run by default**. It returns the count and a `plan_hash`; sending `{"confirm": "<hash>"}`
  revokes every session, including yours. The hash covers the set of active sessions, so if anyone signs in or out in between you get
  `409 PLAN_CHANGED` and nothing is revoked.
- CLI: `veyron sessions`, `veyron session-revoke <id>`, `veyron session-revoke --user NAME`, `veyron session-revoke --all [--confirm HASH]`.
- Every change writes a SOC audit event (action `session.revoke*`, actor, target; never a token).

A revoked session is rejected on its next request (the console then signs out). On the replica that handled the revoke the effect is
immediate; other replicas read through a 3-second cache. Records older than their expiry are pruned; at most 1000 are kept (revoked ones go
first, then the oldest, which signs that person out). If the store cannot be written, sign-in fails (503) rather than issuing an unrevocable
token. If it cannot be read, a copy up to 60 seconds old is used, then requests are refused.

What is not a session: API keys, bearer tokens from your provider, the environment admin key, WebSocket tickets. Revoke API keys with
`api-key-delete`. The address shown is the peer address the API saw (an ingress or proxy address when behind one, unless `VEYRON_TRUSTED_PROXIES` names the proxy: `X-Forwarded-For` is
client-controlled and otherwise not trusted). Existing sessions from before this version have no record and keep working until they expire, until
the user's password is reset or their account is deleted.

## SCIM 2.0

Point the provider at `https://<your veyron>/scim/v2` with a bearer token.

**Token.** Settings > Sign-in and provisioning > Create token (or `veyron scim-token rotate`, `POST /api/v1/auth/scim-token`). It has 256 random
bits, is shown once, and only its SHA-256 is stored (Secret `veyron-scim-token`). Rotating replaces it; `veyron scim-token revoke --yes`
or `DELETE /api/v1/auth/scim-token` removes it. Comparison is constant-time. Creation, rotation and revocation are audited.

**Scope.** The token works on `/scim/v2` and nowhere else. On every other path it gets `403`, however it is presented (`Authorization`,
`X-API-Key`), and it is never offered to the API key, session or OIDC checks. In the other direction, API keys and sessions below Admin
get `403` on `/scim/v2`; an Admin credential may call it. `tests/role_matrix.rs` proves both.

**Supported.** `ServiceProviderConfig`, `ResourceTypes`, `Schemas`; `Users` and `Groups` with `GET` (list, `startIndex`, `count` up to 200,
`filter=<attribute> eq "<value>"`), `POST`, `PUT`, `PATCH` (add/replace/remove, with or without a path; Azure's string booleans work)
and `DELETE`. Content type `application/scim+json`.

**Mapping to Veyron.**

- A SCIM user is a Veyron SSO identity: `userName` (matched case-insensitively to the e-mail or username at sign-in, also against `emails`),
  `externalId`, `displayName`, `name`, `emails`, `active`. They do not appear under `/auth/users` (those are local password accounts).
  A `userName` that equals a local account is refused with `409`.
- **Deprovision** (`DELETE`, `PATCH`/`PUT` with `active` false): the user is disabled, sign-in is refused, and their sessions are revoked, all in
  the request, with a SOC audit event. The record stays (disabled) so the history is kept and a re-sign-in is refused; this differs from RFC 7644,
  which would 404 afterwards. Setting `active` true again re-enables it.
- A SCIM group is a **role group**: its `displayName` is matched to a role by the same lists as SSO (`VEYRON_OIDC_GROUP_*`, `VEYRON_OIDC_ROLE_MAP`).
  A member's role at sign-in is the highest of their token groups and their SCIM groups. A change applies at the member's next sign-in
  (existing sessions keep their role until they end; revoke them to force it). These groups are separate from the `/groups` records.
  Settings shows each user's groups and the role those give.

**Not supported.** Bulk, sort, ETags, password changes (passwords are refused: sign-in is through SSO), filter operators other than `eq`
(and `and`/`or`), nested groups, `/Me`. Unknown attributes are rejected with `invalidPath`; common ones Veyron does not store (`title`,
`phoneNumbers`, `addresses`, `roles`, ...) are accepted and dropped. The directory holds at most 2000 users and 500 groups (one ConfigMap).
Changes by the provider on one replica show on others within seconds, not instantly.

## Access review

`GET /api/v1/auth/access-review` (Admin only, even to read) answers "who and what can act here, and what needs a look". The console shows the flagged rows under Settings, below the API keys; `?format=csv` returns every row as a CSV for evidence (names that start with `=`, `+`, `-` or `@` are prefixed with `'` so a spreadsheet does not run them).

| Flag | On | Meaning |
|---|---|---|
| `full_admin` | active key | role `admin`, no namespace limit (empty or `*`) and no route-group limit |
| `no_expiry` | active key | the key never expires |
| `long_lived` | active key | created at least `VEYRON_ACCESS_REVIEW_MAX_KEY_DAYS` ago (default 180; `0` turns it off) |
| `admin_no_mfa` | local user | role `admin` with no confirmed second factor |
| `mfa_enrolment_unfinished` | local user | a seed was issued but the first code was never confirmed |

Expired and revoked keys are listed with their status and never flagged. Rows are sorted worst first.

What it does not know, and says in the response's `basis`: **when a key was last used** (Veyron does not record it, and the audit log keeps only the newest events, so "unused" cannot be judged), and users that exist only through SCIM or single sign-on (their second factor is the identity provider's). It reads; it never revokes or changes anything. Tested on fixtures and the role table only; not run on a cluster.

## Break-glass access

`POST /api/v1/auth/break-glass` (Admin only) issues a full-admin API key that expires on its own. Body: `reason` (10-300 characters: what is broken, which ticket) and optional `minutes` (default 60, at most `VEYRON_BREAK_GLASS_MAX_MINUTES`, default 240, never more than 1440). The key is in the response only and is named `breakglass-<who>-<time>`.

- It is audited as a **high**-severity event with the reason (SOC store and SIEM export) and sent as a warning to the configured notification channels.
- One active break-glass key per person; a second request answers 409 until the first is revoked (`DELETE /api/v1/auth/api-keys/:id`) or expires.
- `GET /api/v1/auth/break-glass` lists the active ones (never a token).
- The access review marks an active break-glass key `break_glass`.

It does not raise anyone's role: the caller must already be an Admin. What it replaces is the long-lived admin key kept "just in case". It does not stop an Admin from also creating an ordinary admin key. Unit tests only (validation, naming, one-per-person, expiry arithmetic, role table); not run on a cluster.

## RBAC

No new Kubernetes permissions: ConfigMaps (`veyron-sessions`, `veyron-scim`) and the Secret `veyron-scim-token` use the verbs Veyron already
has in its own namespace.

## Quick check

```sh
curl -s https://veyron.example.com/api/v1/auth/sso/config
veyron scim-token rotate            # prints the token once
curl -s -H "Authorization: Bearer $SCIM_TOKEN" https://veyron.example.com/scim/v2/ServiceProviderConfig
curl -s -H "Authorization: Bearer $SCIM_TOKEN" https://veyron.example.com/api/v1/vms   # 403: SCIM tokens reach /scim/v2 only
veyron sessions
veyron session-revoke --all          # dry run, prints the plan hash
```
