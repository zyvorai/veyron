#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# reset-admin-password.sh — choose a new random password for the Veyron admin account. Run it ON THE SERVER:
#
#   sudo bash scripts/reset-admin-password.sh
#
# It generates a new random password, stores it in the Secret veyron-api-key (key admin-password), restarts the API so the
# new password takes effect, and prints it ONCE on the screen. The password is never written to a log or put on a command
# line. If /root/veyron-admin-credentials.txt exists it is updated (mode 0600). Other users and API keys are not touched.
#
# Environment: VEYRON_NAMESPACE (default veyron-system), VEYRON_KUBECONFIG (use an existing cluster instead of k3s),
# VEYRON_ROOT (test only; prefix for file paths).

set -euo pipefail

NAMESPACE="${VEYRON_NAMESPACE:-veyron-system}"
ROOT="${VEYRON_ROOT:-}"
CREDENTIALS_FILE="${ROOT}/root/veyron-admin-credentials.txt"
CREDENTIALS_PATH_SHOWN="/root/veyron-admin-credentials.txt"

case "${1:-}" in
    -h|--help)
        sed -n '/^# reset-admin/,/^# Environment/p' "$0" | sed 's/^# \{0,1\}//'
        exit 0 ;;
    "") ;;
    *) echo "Unknown option: $1. Run with --help." >&2; exit 64 ;;
esac

fail() { printf '%s\n' "$1" >&2; exit 1; }

kc() {
    if [ -n "${VEYRON_KUBECONFIG:-}" ]; then k3s kubectl --kubeconfig "${VEYRON_KUBECONFIG}" "$@"
    else k3s kubectl "$@"; fi
}

[ "${VEYRON_FAKE_UID:-$(id -u)}" = "0" ] || fail "This must run as the administrator (root). Run the same command again with sudo in front of it."
command -v k3s >/dev/null 2>&1 || fail "k3s was not found. Run this on the server where Veyron was installed."
kc -n "${NAMESPACE}" get secret veyron-api-key >/dev/null 2>&1 \
    || fail "The Secret veyron-api-key was not found in ${NAMESPACE}. Is Veyron installed on this server?"

NEW_PASSWORD="$( (set +o pipefail; LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 24) )"
[ "${#NEW_PASSWORD}" = 24 ] || fail "Could not generate a password."

# The value goes in by stdin only (never on a command line, so it does not show in the process list or any log).
# A merge patch changes just this key (apply would copy the password into an annotation).
ENCODED="$(printf '%s' "${NEW_PASSWORD}" | base64 | tr -d '\n')"
printf '{"data":{"admin-password":"%s"}}' "${ENCODED}" \
    | kc -n "${NAMESPACE}" patch secret veyron-api-key --type merge --patch-file /dev/stdin >/dev/null \
    || fail "Could not update the Secret veyron-api-key. Nothing was changed."

echo "Restarting Veyron so the new password takes effect (about a minute)..."
kc -n "${NAMESPACE}" rollout restart deployment/veyron-api >/dev/null || fail "The password was changed but Veyron could not be restarted. Run: sudo k3s kubectl -n ${NAMESPACE} rollout restart deployment/veyron-api"
kc -n "${NAMESPACE}" rollout status deployment/veyron-api --timeout=300s >/dev/null || echo "Veyron is still starting; give it a minute before signing in."

if [ -f "${CREDENTIALS_FILE}" ]; then
    url="$(sed -n 's/^Open: *//p' "${CREDENTIALS_FILE}" | head -n1)"
    ( umask 077
      {
        printf 'Veyron admin sign-in (password reset on %s)\n' "$(date -u +%FT%TZ)"
        [ -n "${url}" ] && printf 'Open:      %s\n' "${url}"
        printf 'Username:  admin\n'
        printf 'Password:  %s\n' "${NEW_PASSWORD}"
        printf '\nKeep this file private. To choose a new password, run: sudo bash scripts/reset-admin-password.sh\n'
      } >"${CREDENTIALS_FILE}" ) && chmod 600 "${CREDENTIALS_FILE}"
    saved="  The file ${CREDENTIALS_PATH_SHOWN} was updated with it (readable by root only)."
else
    saved=""
fi

printf '\nThe admin password was changed.\n\n  Username:  admin\n'
printf '  Password:  %s\n\n' "${NEW_PASSWORD}"   # printed once, never logged
echo "Save this now. It is shown only once."
[ -z "${saved}" ] || echo "${saved}"
