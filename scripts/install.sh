#!/usr/bin/env bash
# Copyright 2027 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# install.sh — turn a bare Ubuntu 24.04/26.04 or Debian 12/13 server into a working Veyron VM platform.
#
#   curl -fsSL https://raw.githubusercontent.com/zyvorai/veyron/main/scripts/install.sh | sudo bash
#   curl -fsSL https://raw.githubusercontent.com/zyvorai/veyron/main/scripts/install.sh | sudo bash -s -- --check
#
# No Kubernetes, FluxVM or Kairon knowledge needed. It checks the server, fixes known problems, installs everything,
# waits until it is healthy, then prints the address to open, the admin sign-in (password shown once, also saved in /root/veyron-admin-credentials.txt) and a one-time setup code. Safe to run again: it repairs
# what is missing and never deletes data. Log: /var/log/veyron-install.log. Details: docs/install.md.
#
# Options:
#   --check                 only check the server and the installation; change nothing
#   --uninstall             remove Veyron and Kairon (machine disks are kept); needs --yes or a typed confirmation
#   --build-from-source     build the Veyron image on this server (about 45 minutes) instead of downloading it
#   --version X             Veyron version (default: the version in Cargo.toml)
#   --image REF             Veyron image to run (default: ghcr.io/zyvorai/veyron:<version>)
#   --address HOST          address to print for this server (default: its main IP address)
#   --port N                public port for Veyron (default 30151; 30000-32767)
#   --yes, -y               do not ask questions
#   --force                 continue even if the checks find problems (not recommended)
#   -h, --help
#   Console through the Setura gateway (optional): set VEYRON_GATEWAY_HOST=veyron.example.com (see docs/setura.md)
#
# Environment: VEYRON_VERSION, VEYRON_IMAGE, VEYRON_NODE_PORT, KAIRON_VERSION, FLUXVM_VERSION,
# K3S_VERSION, HELM_VERSION, VEYRON_INSTALL_REF (which Veyron source to fetch when run through curl; default main).
#
# Optional, off by default (docs/setura.md): serve the console through Setura, Zyvor's Gateway API gateway, as well as
# on the port above. Setura is installed only if the cluster has none. Pass the same variables to re-runs and --check.
#   VEYRON_GATEWAY_HOST        DNS name to serve the console at, e.g. veyron.example.com
#   VEYRON_GATEWAY_TLS_SECRET  your kubernetes.io/tls Secret in the Veyron namespace (default: a self-signed one is made)
#   VEYRON_GATEWAY_HTTP_PORT, VEYRON_GATEWAY_HTTPS_PORT  node ports when Setura is installed here (30080, 30443)
#   VEYRON_GATEWAY_PUBLIC_PORT HTTPS port browsers use, if the installer cannot tell (e.g. a proxy in front)
#   SETURA_VERSION, SETURA_IMAGE, GATEWAY_API_VERSION

# shellcheck disable=SC2034  # settings are shared with the sourced lib/installer files
# shellcheck source-path=SCRIPTDIR
set -euo pipefail

INSTALLER_ARGS="$*"
SCRIPT_PATH="${BASH_SOURCE[0]:-}"
SCRIPT_DIR=""
[ -n "${SCRIPT_PATH}" ] && [ -f "${SCRIPT_PATH}" ] && SCRIPT_DIR="$(cd "$(dirname "${SCRIPT_PATH}")" && pwd)"

# ---- Run through `curl | bash`: fetch the matching source (scripts and manifests), then run it from there. ----
if [ -z "${SCRIPT_DIR}" ] || [ ! -f "${SCRIPT_DIR}/lib/installer/common.sh" ]; then
    ref="${VEYRON_INSTALL_REF:-main}"
    src="${VEYRON_ROOT:-}/var/lib/veyron-installer/src"
    echo "Fetching the Veyron installer files (${ref})..."
    mkdir -p "${src}"
    if ! curl -fsSL "https://codeload.github.com/zyvorai/veyron/tar.gz/${ref}" | tar -xz -C "${src}" --strip-components=1; then
        echo "Could not download the installer files from github.com. Check the internet connection and try again." >&2
        exit 1
    fi
    exec bash "${src}/scripts/install.sh" "$@"
fi

REPO_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
# shellcheck source=lib/installer/common.sh
source "${SCRIPT_DIR}/lib/installer/common.sh"
# shellcheck source=lib/installer/preflight.sh
source "${SCRIPT_DIR}/lib/installer/preflight.sh"
# shellcheck source=lib/installer/host-fixes.sh
source "${SCRIPT_DIR}/lib/installer/host-fixes.sh"
# shellcheck source=cluster/versions.env
source "${SCRIPT_DIR}/cluster/versions.env"

CARGO_VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "${REPO_DIR}/Cargo.toml" 2>/dev/null | head -n1)"
VEYRON_VERSION="${VEYRON_VERSION:-${CARGO_VERSION:-0.7.0}}"
K3S_VERSION="${K3S_VERSION:-v1.35.6+k3s1}"
HELM_VERSION="${HELM_VERSION:-v3.18.6}"
FLUXVM_VERSION="${FLUXVM_VERSION:-0.4.40}"
KAIRON_VERSION="${KAIRON_VERSION:-}"
NODE_PORT="${VEYRON_NODE_PORT:-30151}"
NAMESPACE="${VEYRON_NAMESPACE:-veyron-system}"
PUBLIC_ADDRESS="${VEYRON_ADDRESS:-}"
MODE=install
BUILD_FROM_SOURCE=0
ASSUME_YES=0
FORCE=0
IMAGE_SET="${VEYRON_IMAGE:-}"
GATEWAY_HOST="${VEYRON_GATEWAY_HOST:-}"
GATEWAY_TLS_SECRET="${VEYRON_GATEWAY_TLS_SECRET:-}"
GATEWAY_HTTP_NODE_PORT="${VEYRON_GATEWAY_HTTP_PORT:-30080}"
GATEWAY_HTTPS_NODE_PORT="${VEYRON_GATEWAY_HTTPS_PORT:-30443}"
GATEWAY_PUBLIC_PORT="${VEYRON_GATEWAY_PUBLIC_PORT:-}"
SETURA_VERSION="${SETURA_VERSION:-0.10.0}"
SETURA_IMAGE="${SETURA_IMAGE:-ghcr.io/zyvorai/zyvor-setura-gateway:${SETURA_VERSION}}"
GATEWAY_API_VERSION="${GATEWAY_API_VERSION:-v1.7.0}"

usage() { sed -n '/^# Options:/,/^# Environment/p' "${SCRIPT_DIR}/install.sh" | sed 's/^# \{0,1\}//; /^Environment/d'; }

need_value() { [ -n "${2:-}" ] || { echo "The option $1 needs a value. See --help." >&2; exit 64; }; }

while [ $# -gt 0 ]; do
    case "$1" in
        --check) MODE=check ;;
        --uninstall) MODE=uninstall ;;
        --build-from-source) BUILD_FROM_SOURCE=1 ;;
        --version) need_value "$@"; VEYRON_VERSION="$2"; shift ;;
        --image) need_value "$@"; IMAGE_SET="$2"; shift ;;
        --address) need_value "$@"; PUBLIC_ADDRESS="$2"; shift ;;
        --port) need_value "$@"; NODE_PORT="$2"; shift ;;
        --yes|-y) ASSUME_YES=1 ;;
        --force) FORCE=1 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown option: $1" >&2; echo "Run with --help to see the options." >&2; exit 64 ;;
    esac
    shift
done

case "${NODE_PORT}" in ''|*[!0-9]*) echo "--port must be a number between 30000 and 32767." >&2; exit 64 ;; esac
if [ "${NODE_PORT}" -lt 30000 ] || [ "${NODE_PORT}" -gt 32767 ]; then
    echo "--port must be between 30000 and 32767." >&2; exit 64
fi

if [ -n "${GATEWAY_HOST}" ]; then
    # A Gateway API hostname: lower-case DNS name, not an IP address, URL or host:port.
    if ! printf '%s' "${GATEWAY_HOST}" | grep -Eq '^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*$' \
            || ! printf '%s' "${GATEWAY_HOST}" | grep -q '[a-z]'; then
        echo "VEYRON_GATEWAY_HOST must be a DNS name such as veyron.example.com (no https://, port or IP address)." >&2; exit 64
    fi
elif [ -n "${GATEWAY_TLS_SECRET}" ]; then
    echo "VEYRON_GATEWAY_TLS_SECRET needs VEYRON_GATEWAY_HOST." >&2; exit 64
fi
for p in "${GATEWAY_HTTP_NODE_PORT}" "${GATEWAY_HTTPS_NODE_PORT}" ${GATEWAY_PUBLIC_PORT}; do
    case "${p}" in ''|*[!0-9]*) echo "The VEYRON_GATEWAY_*_PORT values must be numbers." >&2; exit 64 ;; esac
done

if [ "${BUILD_FROM_SOURCE}" = 1 ]; then
    VEYRON_IMAGE="${IMAGE_SET:-docker.io/library/veyron:${VEYRON_VERSION}}"
else
    VEYRON_IMAGE="${IMAGE_SET:-ghcr.io/zyvorai/veyron:${VEYRON_VERSION}}"
fi

# shellcheck source=lib/installer/stack.sh
source "${SCRIPT_DIR}/lib/installer/stack.sh"
# shellcheck source=lib/installer/gateway.sh
source "${SCRIPT_DIR}/lib/installer/gateway.sh"

# name|what a person sees. Order matters.
steps_table() {
    cat <<'TABLE'
packages|Basic software (podman, curl, acl, git)
registries|Container image names
image-cache|Image storage folder
console-access|Screen (console) access for machines
k3s|Cluster engine
helm|Package tool
fluxvm|Virtual machine engine (FluxVM)
apparmor|Security profile fix for newer Ubuntu
kairon|Machine scheduler (Kairon)
veyron-image|Veyron program
veyron-config|Veyron settings
link-kairon|Link between Veyron and the scheduler
veyron-deploy|Veyron
setup-code|One-time setup code
TABLE
    if [ -n "${GATEWAY_HOST}" ]; then
        printf '%s\n' 'setura|Gateway (Setura)' 'console-gateway|Console through the gateway'
    fi
}

do_check() {
    local rc=0 name desc
    MODE=check
    run_preflight || rc=1
    head_line "Checking the installation"
    if ! have k3s; then
        bad "Nothing is installed yet. Run without --check to install."
        return 1
    fi
    while IFS='|' read -r name desc; do
        if "verify_${name//-/_}" >/dev/null 2>&1; then ok "${desc}"
        else bad "${desc}: missing or not working"; rc=1; fi
    done < <(steps_table)
    if _veyron_healthy; then ok "Veyron answers on https://$(server_address):${NODE_PORT}/console"
    else bad "Veyron does not answer yet"; rc=1; fi
    if [ "${rc}" = 0 ]; then say "Everything is healthy."
    else say "Something needs attention. Run without --check to repair it (nothing is deleted)."; fi
    return "${rc}"
}

do_install() {
    local name desc code
    run_preflight || exit 1
    head_line "Installing (about 15 minutes with a published Veyron image)"
    [ "${BUILD_FROM_SOURCE}" = 1 ] && say "  Mode: build Veyron on this server (about 45 extra minutes)."
    while IFS='|' read -r name desc; do
        step "${name}" "${desc}"
    done < <(steps_table)
    head_line "Waiting for Veyron to answer"
    if ! wait_for_health; then
        die "Veyron was installed but is not answering yet." "Run: sudo bash scripts/install.sh --check   (and read ${LOG_FILE})"
    fi
    ok "Veyron is healthy."
    printf '\n%s========================================%s\n' "${C_BLD}" "${C_OFF}"
    say "Veyron is ready."
    say ""
    say "  Open:  https://$(server_address):${NODE_PORT}/console"
    print_first_signin "https://$(server_address):${NODE_PORT}/console"
    say ""
    if setup_code_used; then
        say "  Setup was already completed on this server; sign in with the account you created."
    else
        code="$(setup_code_value)"
        printf '  Setup code:  %s\n' "${code}"   # printed, never logged
        say ""
        say "  Enter the setup code on the first screen. Your browser will warn about the certificate; that is expected."
    fi
    [ -z "${GATEWAY_HOST}" ] || print_gateway_info
    printf '%s========================================%s\n' "${C_BLD}" "${C_OFF}"
    _log "install finished; setup code and admin password shown on screen only"
}

main() {
    log_init
    case "${MODE}" in
        check) do_check; exit $? ;;
        uninstall)
            [ "$(current_uid)" = "0" ] || die "Removing needs the administrator (root)." "Run again with sudo."
            do_uninstall; exit $? ;;
    esac
    [ "$(current_uid)" = "0" ] || die "This must run as the administrator (root)." "Run the same command again with sudo in front of it."
    if have flock; then
        exec 9>"${STATE_DIR}/lock"
        flock -n 9 || die "Another install is already running on this server." "Wait for it to finish."
    fi
    export PATH="${ROOT}/usr/local/bin:${PATH}"
    do_install
}

main
