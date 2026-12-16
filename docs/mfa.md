# Two-step verification (MFA) for console sign-in

Veyron can ask for a second factor when someone signs in to the console with a username and password.

| Method | Status |
|---|---|
| Authenticator app (TOTP, RFC 6238: SHA-1, 6 digits, 30 s) | Built. Tested against the RFC 4226 and RFC 6238 vectors and through the real HTTP router. |
| Recovery codes (10, single use) | Built. |
| WebAuthn / passkeys | **Not built.** Not verified with a real authenticator. See "Why not WebAuthn" below. |

## What it covers, and what it does not

- Covered: `POST /api/v1/auth/login` (username + password).
- **Not affected:** API keys (`X-API-Key`, Bearer keys), SCIM and automation tokens, and single sign-on / OIDC sign-in. Those
  have no second step; an identity provider owns the factor for SSO. A role that must use MFA can still be reached by an API key
  of that role, so treat API keys as credentials of their own (scope, expire and rotate them).
- Default: **off**. No role is required to use MFA, so enabling the feature locks nobody out.

## Enrolling (Settings > Security: two-step verification)

1. **Set up** shows the setup key, an `otpauth://` URI and a QR code **once**. Nothing is active yet.
2. Enter the current 6-digit code to confirm. Only then is MFA on, and 10 recovery codes are shown **once**. They are stored salted and
   hashed (SHA-256); each works one time.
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
- Codes and recovery hashes are compared in constant time. Seeds, codes and recovery codes are never logged.

## Audit

SOC audit events (actor, `mfa.<action>`, target `user/<name>`, outcome): `enrol`, `verify` (failure), `lockout`, `recovery_used`,
`remove` (user turned it off), `recovery_regenerate`, `policy`, `reset`.

## Lost authenticator: admin reset

- Console: Settings > Security > Reset MFA (admin). API: `POST /api/v1/auth/mfa/admin/users/:user/reset` is a **dry run** unless the body is
  `{"dry_run": false, "confirm": "<username>"}`.
- CLI: `veyron mfa-status` and `veyron mfa-reset <user>` (dry run; add `--apply --confirm <user>`). It works from a machine with cluster access
  when no admin can sign in, and writes the same audit event. Reset also clears a lockout.

## Storage

One Secret, `veyron-mfa` (key `mfa.json`) in Veyron's namespace: the policy, and per user the base32 TOTP seed, the salted recovery-code hashes
and the attempt counters. **The seed is stored in the Secret as is, not encrypted a second time**: anyone who can read Secrets in that
namespace can read it (the same trust as `veyron-users` and the JWT signing key). State backups do not include this Secret (re-enrol after a restore, or an admin can reset). No new RBAC: the API already manages Secrets in its namespace.

## API summary

| Route | Role |
|---|---|
| `POST /auth/mfa/verify`, `/auth/mfa/enrol/begin`, `/auth/mfa/enrol/confirm` | public, need the `mfa_token` from login |
| `GET /auth/mfa/status`, `POST /auth/mfa/totp/begin`, `/totp/confirm`, `/disable`, `/recovery/regenerate` | any console account (API keys get 403) |
| `GET /auth/mfa/webauthn` | 501, not built |
| `GET/PUT /auth/mfa/admin/policy`, `GET /auth/mfa/admin/users`, `POST /auth/mfa/admin/users/:user/reset` | Admin |

## Why not WebAuthn

A correct WebAuthn relying party must parse CBOR, verify attestation and assertion signatures, check origin, RP ID hash, counters and
user verification. The vetted Rust implementation (`webauthn-rs`) links the system OpenSSL, which Veyron's static builds do not ship and
this slice did not add. Hand-rolling it without a real authenticator to test against would be a security risk, so it is **not built**; the API
and console say so. Adding it later fits next to TOTP: another factor in the same `veyron-mfa` document and the same sign-in challenge.

## Verification level

- TOTP, recovery codes, lockout, replay, policy and challenge signing: unit tests with known vectors, plus a router test
  (`tests/mfa_flow.rs`) that signs in through the real handlers against a mock Kubernetes Secret store.
- Not run against a live cluster or a real authenticator app on the demo host.
