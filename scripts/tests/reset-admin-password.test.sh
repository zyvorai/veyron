#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Tests for scripts/reset-admin-password.sh against a FAKE `k3s` (no cluster, no root, no network).
#   bash scripts/tests/reset-admin-password.test.sh
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT="${HERE}/../reset-admin-password.sh"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/veyron-reset-test.XXXXXX")"
trap 'rm -rf "${WORK}"' EXIT
PASS=0; FAIL=0
t_ok()   { PASS=$((PASS + 1)); printf '  ok   %s\n' "$1"; }
t_fail() { FAIL=$((FAIL + 1)); printf '  FAIL %s\n' "$1"; }
assert_eq()       { if [ "$2" = "$3" ]; then t_ok "$1"; else t_fail "$1 (want '$3', got '$2')"; fi; }
assert_contains() { if printf '%s' "$2" | grep -qF -- "$3"; then t_ok "$1"; else t_fail "$1 (missing: $3)"; fi; }
assert_absent()   { if printf '%s' "$2" | grep -qF -- "$3"; then t_fail "$1 (found a value it must not show)"; else t_ok "$1"; fi; }

mkdir -p "${WORK}/bin" "${WORK}/state" "${WORK}/root/root"
export FAKE_STATE="${WORK}/state" VEYRON_ROOT="${WORK}/root" VEYRON_FAKE_UID=0
# Fake k3s: keeps the Secret as base64 in a file; records every command line (to prove no value is on one).
cat >"${WORK}/bin/k3s" <<'F'
#!/bin/bash
echo "k3s $*" >>"${FAKE_STATE}/calls.log"
args=("$@"); joined="$*"
case "${joined}" in
  *"get secret veyron-api-key"*) [ -e "${FAKE_STATE}/secret" ] || exit 1; exit 0 ;;
  *"patch secret veyron-api-key"*)
      [ -z "${FAKE_PATCH_FAIL:-}" ] || exit 1
      sed -n 's/.*"admin-password":"\([^"]*\)".*/\1/p' >"${FAKE_STATE}/secret" ;;
  *"rollout restart"*) touch "${FAKE_STATE}/restarted" ;;
esac
exit 0
F
chmod +x "${WORK}/bin/k3s"
export PATH="${WORK}/bin:${PATH}"
run() { OUT="$(bash "${SCRIPT}" "$@" 2>&1)"; RC=$?; }
stored() { base64 -d <"${FAKE_STATE}/secret" 2>/dev/null; }

echo "not on the server / not root"
VEYRON_FAKE_UID=1000 run; assert_eq "non-root refused" "${RC}" 1; assert_contains "asks for sudo" "${OUT}" "sudo"
run; assert_eq "missing Secret refused" "${RC}" 1; assert_contains "says Veyron is not installed here" "${OUT}" "was not found"
run --bogus; assert_eq "unknown option exits 64" "${RC}" 64
run --help; assert_eq "--help exits 0" "${RC}" 0

echo "reset"
echo "b2xkLXBhc3N3b3Jk" >"${FAKE_STATE}/secret"   # old dummy value
OLD="$(stored)"
: >"${FAKE_STATE}/calls.log"
run
NEW="$(stored)"
assert_eq "exits 0" "${RC}" 0
assert_eq "new password is 24 alphanumerics" "$(printf '%s' "${NEW}" | grep -cE '^[A-Za-z0-9]{24}$')" 1
[ "${NEW}" != "${OLD}" ] && t_ok "password changed" || t_fail "password changed"
assert_contains "password printed once" "${OUT}" "Password:  ${NEW}"
assert_eq "printed exactly once" "$(printf '%s\n' "${OUT}" | grep -cF "${NEW}")" 1
assert_contains "says Save this now" "${OUT}" "Save this now"
[ -e "${FAKE_STATE}/restarted" ] && t_ok "API restarted" || t_fail "API restarted"
assert_absent "password is not on any command line" "$(cat "${FAKE_STATE}/calls.log")" "${NEW}"
assert_absent "encoded password is not on any command line" "$(cat "${FAKE_STATE}/calls.log")" "$(printf '%s' "${NEW}" | base64 | tr -d '\n')"
[ ! -e "${WORK}/root/root/veyron-admin-credentials.txt" ] && t_ok "no credentials file created when none existed" || t_fail "no credentials file created"

echo "updates an existing credentials file"
F="${WORK}/root/root/veyron-admin-credentials.txt"
printf 'Open:      https://203.0.113.5:30151/console\nPassword:  old-dummy\n' >"${F}"
run
NEW2="$(stored)"
assert_eq "second reset exits 0" "${RC}" 0
assert_contains "file has the new password" "$(cat "${F}")" "Password:  ${NEW2}"
assert_absent "file no longer has the old one" "$(cat "${F}")" "old-dummy"
assert_contains "file keeps the address" "$(cat "${F}")" "https://203.0.113.5:30151/console"
MODE="$(stat -c %a "${F}" 2>/dev/null || stat -f %Lp "${F}")"
assert_eq "file is mode 600" "${MODE}" 600

echo "failure changes nothing and shows nothing"
BEFORE="$(stored)"
FAKE_PATCH_FAIL=1 run
assert_eq "failed update exits 1" "${RC}" 1
assert_absent "no password printed on failure" "${OUT}" "Password:"
assert_eq "secret untouched" "$(stored)" "${BEFORE}"

echo
echo "passed: ${PASS}  failed: ${FAIL}"
[ "${FAIL}" = 0 ]
