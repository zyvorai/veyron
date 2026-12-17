# Two-step verification (MFA) for console sign-in

Veyron can ask for a second factor when someone signs in to the console with a username and password.

| Method | Status |
|---|---|
| Authenticator app (TOTP, RFC 6238: SHA-1, 6 digits, 30 s) | Built. Tested against the RFC 4226 and RFC 6238 vectors and through the real HTTP router. |
| Recovery codes (10, single use) | Built. |
| WebAuthn / passkeys (ES256, EdDSA, RS256; attestation signatures checked, chain not validated) | Built, **not verified on hardware**: tested only against a software fake authenticator and fixed OpenSSL vectors. Off until configured. See "WebAuthn" below. |

## What it covers, and what it does not

- Covered: `POST /api/v1/auth/login` (username + password).
- **Not affected:** API keys (`X-API-Key`, Bearer keys), SCIM and automation tokens, and single sign-on / OIDC sign-in. Those
  have no second step; an identity provider owns the factor for SSO. A role that must use MFA can still be reached by an API key
  of that role, so treat API keys as credentials of their own (scope, expire and rotate them).
- Default: **off**. No role is required to use MFA, so enabling the feature locks nobody out.

## Enrolling (Settings > Security: two-step verification)

1. **Set up** shows the setup key, an `otpauth://` URI and a QR code **once**. Nothing is active yet.
2. Enter the current 6-digit code to confirm. Only then is MFA on, and 10 recovery codes are shown **once**. They are stored salted and
   hashed (SHA-256, 16 characters, about 79 bits); each works one time.
3. **Turn off** and **New recovery codes** need a current code (or a recovery code), so a stolen browser session cannot switch the
   second factor off. Turning it off is refused while the policy requires MFA for your role.

At sign-in, `POST /auth/login` answers `{"mfa_required": true, "mfa_token": "..."}` instead of a session. Send the code with the token to
`POST /auth/mfa/verify` to receive the session. The token is signed with `VEYRON_JWT_SECRET` (it is not a JWT, so no auth path accepts it as
a session), lasts 5 minutes and is voided by a password reset.

## Policy (admin)

`PUT /api/v1/auth/mfa/admin/policy {"require_roles": ["write", "admin"]}` (console: the checkboxes in Settings).

- Users in a required role who have no second factor are **made to enrol at their next password sign-in** (the login answers
  `mfa_enrol_required`; `POST /auth/mfa/enrol/begin` then `/enrol/confirm` finish the sign-in). Nobody is locked out by turning the policy on.
- Safe default for the last admin: you cannot require MFA for `admin` while your own account has none (409), so the change can never leave
  the only admin without a way in. Unknown roles are refused.

## Brute force, replay, lockout

- 5 wrong codes in a row lock that user's second-factor attempts for 15 minutes (a correct code is refused while locked). The counter is
  kept in the store with optimistic writes, so parallel guesses cannot dodge it. The existing per-IP and per-user login rate limit applies too.
- A TOTP code is accepted once: the last accepted time step is stored and codes at or before it are refused. One step of clock skew
  either way is tolerated.
- Codes and recovery hashes are compared in constant time. Seeds, codes and recovery codes are never logged, and the in-memory record redacts
them in `Debug` output. Sign-in only ever checks an enrolled factor: a seed whose first code was never confirmed cannot sign anyone in.

## Audit

SOC audit events (actor, `mfa.<action>`, target `user/<name>`, outcome): `enrol`, `verify` (failure), `lockout`, `recovery_used`,
`remove` (user turned it off), `recovery_regenerate`, `policy`, `reset`.

## Lost authenticator: admin reset

- Console: Settings > Security > Reset MFA (admin). API: `POST /api/v1/auth/mfa/admin/users/:user/reset` is a **dry run** unless the body is
  `{"dry_run": false, "confirm": "<username>"}`.
- CLI: `veyron mfa-status` and `veyron mfa-reset <user>` (dry run; add `--apply --confirm <user>`). It works from a machine with cluster access
  when no admin can sign in, and writes the same audit event. Reset also clears a lockout.

## Storage

One Secret, `veyron-mfa` (key `mfa.json`) in Veyron's namespace: the policy, and per user the **sealed** TOTP seed, the salted recovery-code
hashes, the attempt counters, the registered passkeys (public keys only) and pending WebAuthn challenges.

- **Seeds are encrypted at rest**: AES-256-GCM, bound to the username (so a seed cannot be moved to another account by editing the Secret).
  The key is `VEYRON_MFA_KEY` (64 hex characters) when set, otherwise the `veyron-mfa-key` Secret, created on first use. It is separate from
  the session signing key, so rotating sessions does not strand the seeds. This protects against a leaked copy of `veyron-mfa` alone (a
  backup, a log, a support bundle); anyone who can read **both** Secrets can decrypt the seeds. A TOTP seed has to be recoverable to
  verify a code, so it cannot be hashed. Seeds written by an earlier build in plaintext are still read and are sealed on the next write.
- **Fail closed**: if `veyron-mfa` exists but cannot be parsed or a seed does not open (wrong key, tampering), sign-in answers 503
  `MFA_UNAVAILABLE`. It is never treated as "no MFA". If you lose the key, an admin must reset the affected users (`veyron mfa-reset`).
- State backups do not include these Secrets (re-enrol after a restore, or an admin can reset). No new RBAC: the API already manages Secrets
  in its namespace.

## API summary

| Route | Role |
|---|---|
| `POST /auth/mfa/verify`, `/auth/mfa/enrol/begin`, `/auth/mfa/enrol/confirm` | public, need the `mfa_token` from login |
| `GET /auth/mfa/status`, `POST /auth/mfa/totp/begin`, `/totp/confirm`, `/disable`, `/recovery/regenerate` | any console account (API keys get 403) |
| `POST /auth/mfa/webauthn/assert/begin`, `/assert/finish` | public, need the `mfa_token` from login |
| `GET /auth/mfa/webauthn`, `POST /auth/mfa/webauthn/register/begin`, `/register/finish`, `/remove` | any console account |
| `GET/PUT /auth/mfa/admin/policy`, `GET /auth/mfa/admin/users`, `POST /auth/mfa/admin/users/:user/reset` | Admin |

## WebAuthn (passkeys and security keys): not verified on hardware

Implemented in `src/api/webauthn_core.rs` and `src/api/webauthn_attest.rs` from the W3C WebAuthn specification, with `ring` for the signatures and SHA-256, a small CBOR reader and a small DER reader for attestation certificates
(`webauthn-rs` links the system OpenSSL, which Veyron's static builds do not ship, so it was not used).

**Verification level: a software fake authenticator that follows the specification's byte layouts (`tests/webauthn_flow.rs`, unit tests).
It has not been run with a real security key, platform passkey or browser. Expect to find interoperability bugs on first real use.**

What is checked:

- Registration: `clientDataJSON` type, challenge (constant time) and origin; the `rpIdHash`; user-present flag; the attested credential data and
  its COSE key (ES256 -7, EdDSA -8, RS256 -257 with a 2048 to 8192 bit key); the attestation statement (below); a credential id already registered to
  anyone is refused.
- Assertion: the same client data checks; `rpIdHash`; user present; the signature (with the credential's algorithm) over `authData || SHA-256(clientDataJSON)`; and
  the **signature counter**, which must advance (both zero means the authenticator has no counter). A counter that does not advance is refused
  and audited as `webauthn_clone_suspected` (a possible cloned key).
- Challenges are server-side, in the `veyron-mfa` document: 256 random bits, single use (burned even when the response is wrong), 5 minutes,
  bound to the user and to `register` or `assert`, at most 5 pending per user.
- Failed passkey answers count toward the same lockout as wrong TOTP codes (5 in a row, 15 minutes).

### Attestation

Registration asks for `attestation: "none"` unless the Admin policy `require_attestation` is on (then `direct`). Whatever statement comes back
is checked by format and the result is stored on the credential as `attestation`:

| Stored value | Meaning |
|---|---|
| `none` | The authenticator sent no statement. Accepted; make and model are not verified. |
| `packed-basic` | `packed` with `x5c`: the signature over `authData \|\| clientDataHash` verifies with the leaf certificate's key and the statement's algorithm. |
| `packed-self` | `packed` without `x5c`: signature verifies with the credential's own key. Proves key possession only. |
| `fido-u2f` | `fido-u2f`: signature over the U2F verification data verifies with the (P-256) certificate key. |
| `unverified:<fmt>` | Any other format (tpm, android-key, apple, ...) or ECDAA: nothing was checked. Never shown as verified. |
| `unverified` / empty | Registered before statements were checked. |

A statement of a checked format that does not verify refuses the registration (`WEBAUTHN_ATTESTATION_INVALID`). The console shows, per
credential, the algorithm and a label; a valid signature reads **"attestation signature valid (chain not validated)"**.

**The certificate chain is not validated to a vendor root**, and the certificate's validity period, extensions (such as the packed AAGUID
requirement) and revocation are not examined; Veyron ships no trust anchors or metadata service. So a valid signature means the statement is
internally consistent, not that the device is genuine: anyone can make a statement with a certificate of their own.

`require_attestation` (default **off**, `PUT /auth/mfa/admin/policy`, field absent keeps the current value, audited): registration is refused
(`WEBAUTHN_ATTESTATION_REQUIRED`) unless the status is `packed-basic` or `fido-u2f`. Given the chain caveat, treat it as a consistency check.
It does not affect passkeys already registered.

What is **not** done:

- Certificate chain validation, trust anchors, FIDO metadata (see above); `tpm`, `android-key`, `android-safetynet`, `apple` statements are
  stored as `unverified:<fmt>`.
- Algorithms other than ES256, EdDSA (Ed25519) and RS256 (RSASSA-PKCS1-v1_5, SHA-256; PS256 is not supported).
- No resident-key (discoverable credential) sign-in without a password: a passkey is a second factor after the password.

Rules and configuration:

- Off until `VEYRON_WEBAUTHN_RP_ID` (the bare domain, e.g. `veyron.example.com`) and `VEYRON_WEBAUTHN_ORIGINS` (comma separated, `https://`
  only, or `http://localhost`; each host must be the rp id or a subdomain) are set. Not derived from request headers, which a client controls.
  Until then the routes answer 503 `WEBAUTHN_NOT_CONFIGURED`. Changing the rp id strands existing passkeys.
- A passkey is added **next to TOTP**, never instead of it: registering needs TOTP already enabled and a current code (or recovery code) as
  step-up, so recovery codes always exist. Removing a passkey also needs a code. Turning TOTP off or an admin reset removes the passkeys too.
- At sign-in `POST /auth/login` lists `"webauthn"` in `methods` when the account has a passkey and WebAuthn is configured; the console tries the
  passkey first and falls back to the code form if the browser prompt is cancelled.
- **Rate limit**: a passkey sign-in spends one login rate-limit slot at `assert/begin`; `assert/finish` of the same ceremony (it needs that
  single-use challenge) spends none. A failed finish spends another slot, so guessing is still throttled, and the per-user lockout is unchanged.
  With the password step that is 2 of the 10 slots per client and user per 5 minutes (5 passkey sign-ins, where it was 3).
- Audit events: `webauthn_register`, `webauthn_remove`, `webauthn_verify`, `webauthn_clone_suspected`.

## Verification level

- TOTP, recovery codes, lockout, replay, policy and challenge signing: unit tests with known vectors, plus a router test
  (`tests/mfa_flow.rs`) that signs in through the real handlers against a mock Kubernetes Secret store.
- Passkeys: unit tests (CBOR, client data, rp id, signatures, counters, challenges), `src/api/webauthn_vectors.rs` (ES256, EdDSA and RS256
  registration and assertion; attestation `none`, `packed` self and basic, `fido-u2f`, unknown formats; negative cases: bad signature, wrong rp hash,
  wrong algorithm, tampered statements; fixed OpenSSL RS256 vectors, the RFC 8032 Ed25519 vector, real OpenSSL certificates) and
  `tests/webauthn_flow.rs` (registration, sign-in, replay, wrong origin, bad signature, cloned counter, removal, lockout, rate limit,
  `require_attestation`) against the software fake authenticator, plus vitest for the browser glue with a fake `navigator.credentials`.
- Not run against a live cluster, a real authenticator app, a real security key or a real browser.
