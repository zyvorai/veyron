# shellcheck shell=bash
# shellcheck disable=SC2034
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# preflight.sh — plain-English checks of the server, with a fix for every failure.
# Needs common.sh. Counters: PF_FAIL, PF_WARN.

OS_RELEASE="${ROOT}/etc/os-release"
CPUINFO="${ROOT}/proc/cpuinfo"
MEMINFO="${ROOT}/proc/meminfo"
KVM_DEV="${ROOT}/dev/kvm"
PF_FAIL=0
PF_WARN=0
MIN_RAM_MIB="${VEYRON_MIN_RAM_MIB:-7400}"     # "8 GB" servers report about 7.7 GiB
WARN_RAM_MIB="${VEYRON_WARN_RAM_MIB:-15000}"  # "16 GB" servers report about 15.5 GiB
MIN_DISK_KB="${VEYRON_MIN_DISK_KB:-40000000}" # 40 GB
REQUIRED_PORTS="80 443 6443 8443"             # plus the Veyron port, added by pf_ports

pf_ok()   { ok "$1"; }
pf_warn() { PF_WARN=$((PF_WARN + 1)); warn "$1"; [ -n "${2:-}" ] && hint "$2"; return 0; }
pf_fail() { PF_FAIL=$((PF_FAIL + 1)); bad "$1"; [ -n "${2:-}" ] && hint "$2"; return 0; }

pf_root() {
    if [ "$(current_uid)" = "0" ]; then
        pf_ok "Running as the administrator (root)."
    elif [ "${MODE:-install}" = "check" ]; then
        pf_warn "Not running as the administrator, so some checks may be incomplete." "Run: sudo bash scripts/install.sh --check"
    else
        pf_fail "This must run as the administrator (root)." "Run the same command again with sudo in front of it."
    fi
}

pf_arch() {
    local arch="${VEYRON_FAKE_ARCH:-$(uname -m)}"
    case "${arch}" in
        x86_64|amd64) pf_ok "Processor type is 64-bit Intel/AMD (${arch})." ;;
        *) pf_fail "This processor type (${arch}) is not supported yet. Only 64-bit Intel/AMD (x86_64) servers are." \
                   "Use an x86_64 server." ;;
    esac
}

pf_os() {
    if [ ! -r "${OS_RELEASE}" ]; then
        pf_fail "Could not tell which operating system this is." "Use Ubuntu 24.04 or 26.04, or Debian 12 or 13."
        return
    fi
    local id ver name
    id="$(sed -n 's/^ID=//p' "${OS_RELEASE}" | head -n1 | tr -d '"')"
    ver="$(sed -n 's/^VERSION_ID=//p' "${OS_RELEASE}" | head -n1 | tr -d '"')"
    name="${id} ${ver}"
    case "${id}:${ver}" in
        ubuntu:24.04|ubuntu:26.04|debian:12|debian:13) pf_ok "Operating system ${name} is supported." ;;
        *) pf_fail "Operating system '${name}' is not supported. Supported: Ubuntu 24.04 or 26.04, Debian 12 or 13." \
                   "Reinstall the server with one of those, or run with --force to try anyway (not tested)." ;;
    esac
}

pf_virt() {
    local flags=0
    grep -Eq '(^|[[:space:]])(vmx|svm)([[:space:]]|$)' "${CPUINFO}" 2>/dev/null && flags=1
    if [ ! -e "${KVM_DEV}" ] && [ "${flags}" = 1 ] && have modprobe && [ "$(current_uid)" = "0" ] && [ "${MODE:-install}" != "check" ]; then
        run modprobe kvm_intel || run modprobe kvm_amd || true   # CPU supports it; load the module
    fi
    if [ -e "${KVM_DEV}" ]; then
        pf_ok "Virtualization is available (/dev/kvm)."
    elif [ "${flags}" = 1 ]; then
        pf_fail "The processor supports virtualization but it is not usable (/dev/kvm is missing)." \
                "Run: sudo modprobe kvm_intel   (or kvm_amd on AMD). If that fails, virtualization is switched off in the BIOS; turn on Intel VT-x or AMD-V."
    else
        pf_fail "Virtualization is switched off in the BIOS; turn on Intel VT-x or AMD-V." \
                "If this server is itself a virtual machine, ask your provider to enable nested virtualization (or pick a bare-metal server)."
    fi
}

pf_ram() {
    local kb mib
    kb="$(sed -n 's/^MemTotal:[[:space:]]*\([0-9]*\).*/\1/p' "${MEMINFO}" 2>/dev/null | head -n1)"
    if [ -z "${kb}" ]; then pf_warn "Could not read how much memory this server has."; return; fi
    mib=$((kb / 1024))
    if [ "${mib}" -lt "${MIN_RAM_MIB}" ]; then
        pf_fail "This server has about $((mib / 1024)) GB of memory; at least 8 GB is needed." "Use a server with 8 GB of memory or more (16 GB or more is better)."
    elif [ "${mib}" -lt "${WARN_RAM_MIB}" ]; then
        pf_warn "This server has about $((mib / 1024)) GB of memory. It will work, but 16 GB or more is recommended once you run several machines." ""
    else
        pf_ok "Memory: about $((mib / 1024)) GB."
    fi
}

pf_disk() {
    local dir="${ROOT}/var/lib" free
    [ -d "${dir}" ] || dir="${ROOT}/var"
    [ -d "${dir}" ] || dir="${ROOT:-/}"
    free="$(df -Pk "${dir}" 2>/dev/null | awk 'NR==2 {print $4}')"
    if [ -z "${free}" ]; then pf_warn "Could not read the free disk space."; return; fi
    if [ "${free}" -lt "${MIN_DISK_KB}" ]; then
        pf_fail "Only about $((free / 1000000)) GB of disk space is free; at least 40 GB is needed." \
                "Free some space or attach a bigger disk (virtual machines are stored under /var/lib)."
    else
        pf_ok "Free disk space: about $((free / 1000000)) GB."
    fi
}

# Is anything other than this platform listening on port $1?
_port_owner() { # prints the owning process name, or nothing when the port is free
    local out
    out="$(ss -ltnpH 2>/dev/null | awk -v p=":$1" '$4 ~ p"$" {print $0}' | head -n1)"
    [ -z "${out}" ] && return 0
    printf '%s' "${out}" | grep -o 'users:(("[^"]*"' | sed 's/^users:(("//; s/"$//' | head -n1 | grep . || echo unknown
}

pf_ports() {
    local p owner busy=0
    if ! have ss; then pf_warn "Could not check which network ports are in use (the 'ss' tool is missing)."; return; fi
    for p in ${REQUIRED_PORTS} "${NODE_PORT}"; do
        owner="$(_port_owner "${p}")"
        [ -z "${owner}" ] && continue
        case "${owner}" in
            k3s*|containerd*|kubelet*|fluxvm*|fluxctl*|kairon*|veyron*|kube-*|nginx-ingress*) ;;  # our own earlier install
            *) busy=1; pf_fail "Port ${p} is already used by another program (${owner})." \
                               "Stop that program (for example: sudo systemctl disable --now ${owner}) and run this again." ;;
        esac
    done
    [ "${busy}" = 0 ] && pf_ok "Network ports 80, 443, 6443, 8443 and ${NODE_PORT} are free."
}

# Another Kubernetes (kubeadm, or kubelet packages) owns this server; installing k3s over it would break it.
pf_cluster() {
    [ -e "${ROOT}/etc/kubernetes" ] || return 0
    pf_fail "Kubernetes is already set up on this server (/etc/kubernetes exists), and this installer will not replace it." \
            "Use a server without Kubernetes, or install on your cluster with the Helm chart (see docs/install.md)."
}

pf_internet() {
    local h bad_hosts=""
    for h in github.com ghcr.io; do
        curl -fsS -o /dev/null -I --max-time 15 "https://${h}" >/dev/null 2>&1 || bad_hosts="${bad_hosts} ${h}"
    done
    if [ -z "${bad_hosts}" ]; then
        pf_ok "The internet is reachable (github.com, ghcr.io)."
    else
        pf_fail "This server cannot reach${bad_hosts} on the internet." \
                "Check the server's network, DNS and any firewall or proxy; outgoing HTTPS (port 443) must be allowed."
    fi
}

run_preflight() {
    head_line "Checking this server"
    pf_root; pf_arch; pf_os; pf_virt; pf_ram; pf_disk; pf_cluster; pf_ports; pf_internet
    if [ "${PF_FAIL}" -gt 0 ]; then
        printf '\n'
        if [ "${FORCE:-0}" = 1 ] && [ "${MODE:-install}" = install ]; then
            warn "${PF_FAIL} problem(s) found; continuing because of --force."
            return 0
        fi
        say "This server is not ready: ${PF_FAIL} problem(s) above. Fix them and run the same command again; nothing has been changed."
        return 1
    fi
    [ "${PF_WARN}" -gt 0 ] && say "Ready, with ${PF_WARN} warning(s) above."
    return 0
}
