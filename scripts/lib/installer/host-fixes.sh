# shellcheck shell=bash
# shellcheck disable=SC2034
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# host-fixes.sh — fixes for the problems found on a real fresh Ubuntu 26.04 install. Each pair is verify_X / apply_X
# for the step runner in common.sh; verify never changes anything.

APPARMOR_PROFILE="${ROOT}/etc/apparmor.d/fluxvm"
FLUXVM_INSTANCES_DIR="${ROOT}/var/lib/fluxvm/instances"
FLUXVM_DROPIN="${ROOT}/etc/systemd/system/fluxvm.service.d/console-acl.conf"
REGISTRIES_CONF="${ROOT}/etc/containers/registries.conf.d/10-docker-io.conf"
IMAGE_CACHE_DIR="${ROOT}/var/lib/kairon-node/image-cache"
NODE_UID=65532   # the Kairon node and console run as this user

# ---- packages ----
verify_packages() {
    have podman && have curl && have setfacl && have update-ca-certificates && have git && have openssl
}
apply_packages() {
    export DEBIAN_FRONTEND=noninteractive
    run apt-get update -qq || true
    run apt-get install -y -qq podman curl ca-certificates acl git openssl
}

# ---- container image names: short names like "alpine" resolve to docker.io ----
REGISTRIES_BODY='unqualified-search-registries=["docker.io"]'
verify_registries() {
    [ -f "${REGISTRIES_CONF}" ] && [ "$(cat "${REGISTRIES_CONF}")" = "${REGISTRIES_BODY}" ]
}
apply_registries() {
    mkdir -p "$(dirname "${REGISTRIES_CONF}")" && printf '%s\n' "${REGISTRIES_BODY}" >"${REGISTRIES_CONF}"
}

# ---- image cache directory, owned by the node user ----
verify_image_cache() {
    [ -d "${IMAGE_CACHE_DIR}" ] && [ "$(file_owner "${IMAGE_CACHE_DIR}")" = "${NODE_UID}" ]
}
apply_image_cache() {
    mkdir -p "${IMAGE_CACHE_DIR}" && chown "${NODE_UID}:${NODE_UID}" "${IMAGE_CACHE_DIR}"
}

# ---- VNC console: the node user must reach each VM's console socket ----
_acl_ok() {
    have getfacl || return 1
    local out
    out="$(getfacl -p "${FLUXVM_INSTANCES_DIR}" 2>/dev/null)" || return 1
    printf '%s\n' "${out}" | grep -q "^user:${NODE_UID}:rwx" && printf '%s\n' "${out}" | grep -q "^default:user:${NODE_UID}:rwx"
}
verify_console_access() {
    _acl_ok && [ -f "${FLUXVM_DROPIN}" ] && grep -q '^UMask=0002' "${FLUXVM_DROPIN}"
}
apply_console_access() {
    mkdir -p "${FLUXVM_INSTANCES_DIR}" && chmod 0775 "${FLUXVM_INSTANCES_DIR}" || return 1
    setfacl -m "u:${NODE_UID}:rwx" "${FLUXVM_INSTANCES_DIR}" || return 1
    setfacl -d -m "u:${NODE_UID}:rwx" "${FLUXVM_INSTANCES_DIR}" || return 1
    if ! { [ -f "${FLUXVM_DROPIN}" ] && grep -q '^UMask=0002' "${FLUXVM_DROPIN}"; }; then
        mkdir -p "$(dirname "${FLUXVM_DROPIN}")"
        printf '[Service]\nUMask=0002\n' >"${FLUXVM_DROPIN}"
        if have systemctl; then
            run systemctl daemon-reload || true
            # Only a running FluxVM needs the new umask; a fresh install starts with it.
            systemctl is-active --quiet fluxvm 2>/dev/null && run systemctl restart fluxvm
        fi
    fi
    return 0
}

# ---- AppArmor: Ubuntu 26.04 uses uutils coreutils, so cp/mv resolve to different paths FluxVM's profile did not list.
# (zyvorai/zyvor-fluxvm PR #1037). Add two rules after the helper-tool line in every profile block that has it.
_AA_ANCHOR='/usr/bin/{getopt,cat,cp,mv,'
_AA_RULE1='  /usr/lib/cargo/bin/coreutils/* rix,'
_AA_RULE2='  /usr/bin/gnu{cp,mv} rix,'
verify_apparmor() {
    [ -f "${APPARMOR_PROFILE}" ] || return 0   # no profile (AppArmor not used): nothing to fix
    local a c g
    a="$(grep -cF "${_AA_ANCHOR}" "${APPARMOR_PROFILE}" || true)"
    c="$(grep -cF 'coreutils/* rix,' "${APPARMOR_PROFILE}" || true)"
    g="$(grep -cF 'gnu{cp,mv} rix,' "${APPARMOR_PROFILE}" || true)"
    [ "${c}" -ge "${a}" ] && [ "${g}" -ge "${a}" ]
}
apply_apparmor() {
    local tmp="${APPARMOR_PROFILE}.veyron-new"
    # Drop any stray copies of the two rules, then add them after every anchor line: always ends up with exactly one set.
    grep -vF -e 'coreutils/* rix,' -e 'gnu{cp,mv} rix,' "${APPARMOR_PROFILE}" \
        | awk -v anchor="${_AA_ANCHOR}" -v r1="${_AA_RULE1}" -v r2="${_AA_RULE2}" \
            '{ print } index($0, anchor) { print r1; print r2 }' >"${tmp}" || { rm -f "${tmp}"; return 1; }
    [ -s "${tmp}" ] || { rm -f "${tmp}"; return 1; }
    [ -f "${APPARMOR_PROFILE}.veyron-bak" ] || cp -p "${APPARMOR_PROFILE}" "${APPARMOR_PROFILE}.veyron-bak"
    cat "${tmp}" >"${APPARMOR_PROFILE}" && rm -f "${tmp}"
    if have apparmor_parser && ! run apparmor_parser -r "${APPARMOR_PROFILE}"; then
        cat "${APPARMOR_PROFILE}.veyron-bak" >"${APPARMOR_PROFILE}"   # never leave a profile AppArmor rejects
        run apparmor_parser -r "${APPARMOR_PROFILE}" || true
        return 1
    fi
    return 0
}
