# shellcheck shell=bash
# shellcheck disable=SC2034  # settings are shared across the sourced installer files
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# common.sh — logging, state file and step runner for scripts/install.sh.
# Sourced, never executed. Every path is under ${VEYRON_ROOT} (empty on a real host) so the test suite can point it
# at a temp directory.

ROOT="${VEYRON_ROOT:-}"
STATE_DIR="${ROOT}/var/lib/veyron-installer"
STATE_FILE="${STATE_DIR}/state"
LOG_FILE="${VEYRON_LOG_FILE:-${ROOT}/var/log/veyron-install.log}"

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
    C_RED=$'\033[31m'; C_GRN=$'\033[32m'; C_YEL=$'\033[33m'; C_BLD=$'\033[1m'; C_OFF=$'\033[0m'
else
    C_RED=""; C_GRN=""; C_YEL=""; C_BLD=""; C_OFF=""
fi

log_init() {
    mkdir -p "$(dirname "${LOG_FILE}")" "${STATE_DIR}"
    touch "${LOG_FILE}" "${STATE_FILE}"
    chmod 600 "${LOG_FILE}" "${STATE_FILE}" 2>/dev/null || true
    printf '\n===== veyron installer started %s (args: %s) =====\n' "$(date -u +%FT%TZ)" "${INSTALLER_ARGS:-}" >>"${LOG_FILE}"
}

_log() { [ -f "${LOG_FILE}" ] && printf '%s %s\n' "$(date -u +%T)" "$*" >>"${LOG_FILE}"; return 0; }

say()  { printf '%s\n' "$*"; _log "$*"; }
ok()   { printf '  %s[ok]%s %s\n' "${C_GRN}" "${C_OFF}" "$*"; _log "OK: $*"; }
warn() { printf '  %s[!]%s  %s\n' "${C_YEL}" "${C_OFF}" "$*"; _log "WARN: $*"; }
bad()  { printf '  %s[x]%s  %s\n' "${C_RED}" "${C_OFF}" "$*"; _log "FAIL: $*"; }
hint() { printf '       %s\n' "$*"; _log "  fix: $*"; }
head_line() { printf '\n%s%s%s\n' "${C_BLD}" "$*" "${C_OFF}"; _log "== $*"; }

die() {
    bad "$1"
    [ -n "${2:-}" ] && hint "$2"
    printf '\nSomething went wrong. The full details are in %s\nRun the same command again once the problem is fixed; it picks up where it stopped.\n' "${LOG_FILE}" >&2
    exit 1
}

# run CMD...  — run quietly, everything goes to the log. Returns the command's status.
run() {
    _log "\$ $*"
    "$@" >>"${LOG_FILE}" 2>&1
}

# have CMD — is it on PATH?
have() { command -v "$1" >/dev/null 2>&1; }

current_uid() { printf '%s' "${VEYRON_FAKE_UID:-$(id -u)}"; }

# Owner uid of a path (GNU stat, else BSD stat).
file_owner() { stat -c %u "$1" 2>/dev/null || stat -f %u "$1" 2>/dev/null; }

# poll ATTEMPTS CMD... — retry CMD every VEYRON_POLL_INTERVAL seconds (default 5). VEYRON_POLL_CAP limits attempts (tests).
poll() {
    local n="$1"; shift
    local cap="${VEYRON_POLL_CAP:-}"
    [ -n "${cap}" ] && [ "${n}" -gt "${cap}" ] && n="${cap}"
    local i=0
    while [ "${i}" -lt "${n}" ]; do
        "$@" && return 0
        i=$((i + 1))
        [ "${i}" -lt "${n}" ] && sleep "${VEYRON_POLL_INTERVAL:-5}"
    done
    return 1
}

# ---- state file: "name=status timestamp" (status: installed | existing | done) ----
state_get() { sed -n "s/^$1=\([^ ]*\).*/\1/p" "${STATE_FILE}" 2>/dev/null | tail -n1; }
state_set() {
    local tmp="${STATE_FILE}.tmp"
    grep -v "^$1=" "${STATE_FILE}" >"${tmp}" 2>/dev/null || true
    printf '%s=%s %s\n' "$1" "$2" "$(date -u +%FT%TZ)" >>"${tmp}"
    mv "${tmp}" "${STATE_FILE}"
}
state_del() {
    local tmp="${STATE_FILE}.tmp"
    grep -v "^$1=" "${STATE_FILE}" >"${tmp}" 2>/dev/null || true
    mv "${tmp}" "${STATE_FILE}"
}

# step NAME "plain description" — runs verify_NAME; if it passes the step is skipped. Otherwise runs apply_NAME and
# verifies again. The state file records whether we installed it or found it; the verify function is the truth,
# so a stale state file never causes a skip.
STEP_FAILED=0
step() {
    local name="$1" desc="$2" fn="${1//-/_}"
    if "verify_${fn}" >/dev/null 2>&1; then
        ok "${desc}: already in place"
        [ -n "$(state_get "${name}")" ] || state_set "${name}" existing
        return 0
    fi
    say "  ... ${desc}"
    if ! "apply_${fn}"; then
        STEP_FAILED=1
        die "${desc} did not finish." "${STEP_HINT:-Read the end of ${LOG_FILE}, fix the problem, then run this command again.}"
    fi
    if ! "verify_${fn}" >/dev/null 2>&1; then
        STEP_FAILED=1
        die "${desc} ran but could not be confirmed." "${STEP_HINT:-Read the end of ${LOG_FILE} for details, then run this command again.}"
    fi
    state_set "${name}" installed
    ok "${desc}"
}

# kubectl through k3s (the cluster this installer owns). VEYRON_KUBECONFIG lets an existing cluster be used.
kc() {
    if [ -n "${VEYRON_KUBECONFIG:-}" ]; then
        k3s kubectl --kubeconfig "${VEYRON_KUBECONFIG}" "$@"
    else
        k3s kubectl "$@"
    fi
}

hc() { helm --kubeconfig "${VEYRON_KUBECONFIG:-${ROOT}/etc/rancher/k3s/k3s.yaml}" "$@"; }

# 8 random chars from a look-alike-free alphabet, grouped 4-4 (4F7K-92QD).
random_code() {
    local raw
    raw="$( (set +o pipefail; LC_ALL=C tr -dc '23456789ABCDEFGHJKLMNPQRSTUVWXYZ' </dev/urandom | head -c 8) )"
    printf '%s-%s' "${raw:0:4}" "${raw:4:4}"
}

random_secret() {
    (set +o pipefail; LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c "${1:-32}")
}

# Best guess at this server's address as other machines see it.
server_address() {
    if [ -n "${PUBLIC_ADDRESS:-}" ]; then printf '%s' "${PUBLIC_ADDRESS}"; return; fi
    local ip=""
    if have ip; then
        ip="$(ip -4 route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p' | head -n1)"
    fi
    if [ -z "${ip}" ] && have hostname; then ip="$(hostname -I 2>/dev/null | awk '{print $1}')"; fi
    printf '%s' "${ip:-127.0.0.1}"
}
