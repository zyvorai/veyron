#!/usr/bin/env bash
# Copyright 2027 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Tests for scripts/install.sh. Everything runs against FAKE tools put first on PATH (k3s, helm, curl, systemctl,
# apt-get, podman, ...) and a fake root directory, so it needs no root, no network and no cluster. This proves the
# installer's logic (preflight messages, step order, idempotence, resume, flags); it does NOT prove the real
# k3s/FluxVM/Kairon installs work. See docs/install.md.
#
#   bash scripts/tests/install.test.sh
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INSTALL="${HERE}/../install.sh"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/veyron-install-test.XXXXXX")"
trap 'rm -rf "${WORK}"' EXIT
PASS=0; FAIL=0
t_ok()   { PASS=$((PASS + 1)); printf '  ok   %s\n' "$1"; }
t_fail() { FAIL=$((FAIL + 1)); printf '  FAIL %s\n' "$1"; [ -n "${2:-}" ] && printf '%s\n' "$2" | head -n 25 | sed 's/^/       | /'; }
assert_eq()       { if [ "$2" = "$3" ]; then t_ok "$1"; else t_fail "$1 (want '$3', got '$2')"; fi; }
assert_contains() { if printf '%s' "$2" | grep -qF -- "$3"; then t_ok "$1"; else t_fail "$1 (missing: $3)" "$2"; fi; }
assert_absent()   { if printf '%s' "$2" | grep -qF -- "$3"; then t_fail "$1 (found: $3)" "$2"; else t_ok "$1"; fi; }
assert_match()    { if printf '%s' "$2" | grep -Eq -- "$3"; then t_ok "$1"; else t_fail "$1 (no match: $3)" "$2"; fi; }
assert_file()     { if [ -e "$2" ]; then t_ok "$1"; else t_fail "$1 (missing file $2)"; fi; }
assert_nofile()   { if [ ! -e "$2" ]; then t_ok "$1"; else t_fail "$1 (unexpected file $2)"; fi; }
calls() { grep -c -- "$1" "${FAKE_STATE}/calls.log" 2>/dev/null || true; }

# ---------------------------------------------------------------------------------------------- fake world
make_fakes() {
    local bin="$1" late="$2"
    mkdir -p "${bin}" "${late}"
    w() { cat >"$1"; chmod +x "$1"; }

    # Things that exist on any fresh server.
    w "${bin}/ss" <<'F'
#!/bin/sh
cat "${FAKE_STATE}/ss.txt" 2>/dev/null; exit 0
F
    w "${bin}/df" <<'F'
#!/bin/sh
echo "Filesystem 1024-blocks Used Available Capacity Mounted"
echo "/dev/fake 999999999 1 ${FAKE_DISK_KB:-200000000} 1% /"
F
    w "${bin}/modprobe" <<'F'
#!/bin/sh
echo "modprobe $*" >>"${FAKE_STATE}/calls.log"; exit 1
F
    w "${bin}/chown" <<'F'
#!/bin/sh
echo "chown $*" >>"${FAKE_STATE}/calls.log"; touch "${FAKE_STATE}/chowned"
F
    w "${bin}/stat" <<'F'
#!/bin/sh
if [ -e "${FAKE_STATE}/chowned" ]; then echo 65532; else echo 0; fi
F
    w "${bin}/apparmor_parser" <<'F'
#!/bin/sh
echo "apparmor_parser $*" >>"${FAKE_STATE}/calls.log"; exit "${FAKE_APPARMOR_RC:-0}"
F
    w "${bin}/apt-get" <<'F'
#!/bin/sh
echo "apt-get $*" >>"${FAKE_STATE}/calls.log"
case "$*" in *install*) cp "${FAKE_LATE}"/* "${FAKE_BIN}/" ;; esac
exit 0
F
    w "${bin}/systemctl" <<'F'
#!/bin/sh
echo "systemctl $*" >>"${FAKE_STATE}/calls.log"
case "$*" in
  "is-active --quiet fluxvm") [ -e "${FAKE_STATE}/fluxvm_installed" ]; exit $? ;;
esac
exit 0
F
    w "${bin}/hostname" <<'F'
#!/bin/sh
echo testhost
F
    w "${bin}/curl" <<'F'
#!/bin/sh
echo "curl $*" >>"${FAKE_STATE}/calls.log"
out=""; url=""
while [ $# -gt 0 ]; do
  case "$1" in -o) out="$2"; shift ;; http*) url="$1" ;; esac; shift
done
case "${url}" in
  https://github.com|https://ghcr.io) [ -z "${FAKE_NO_NET:-}" ]; exit $? ;;
  https://codeload.github.com/*) tar -czf - -C "${FAKE_PKG}" veyron-main ;;
  https://api.github.com/*) echo '{"tag_name": "v0.10.99"}'; exit 0 ;;
  */readyz) [ -e "${FAKE_STATE}/fluxvm_installed" ]; exit $? ;;
  */api/v1/health) [ -e "${FAKE_STATE}/deploy_veyron-api" ]; exit $? ;;
  https://get.k3s.io) printf '#!/bin/sh\necho "k3s-install $INSTALL_K3S_VERSION | $INSTALL_K3S_EXEC" >>"${FAKE_STATE}/calls.log"\ncp "${FAKE_LATE}/k3s" "${FAKE_BIN}/k3s"\ntouch "${FAKE_STATE}/k3s_installed"\n' >"${out}" ;;
  *fluxvm*install.sh) printf '#!/bin/sh\necho "fluxvm-install $*" >>"${FAKE_STATE}/calls.log"\ncase "$*" in *--uninstall*) rm -f "${FAKE_STATE}/fluxvm_installed";; *) touch "${FAKE_STATE}/fluxvm_installed";; esac\n' >"${out}" ;;
  *helm-*.tar.gz) d="$(mktemp -d)"; mkdir "${d}/linux-amd64"; cp "${FAKE_LATE}/helm" "${d}/linux-amd64/helm"; tar -czf "${out}" -C "${d}" linux-amd64 ;;
  */standard-install.yaml) : ;;
  */setura_*.tar.gz) d="$(mktemp -d)"; cp "${FAKE_LATE}-setura" "${d}/setura"; tar -czf "${out}" -C "${d}" setura
      echo "$( (sha256sum "${out}" 2>/dev/null || shasum -a 256 "${out}") | awk '{print $1}')  ${url##*/}" >"${FAKE_STATE}/setura.sum" ;;
  */checksums.txt) if [ -n "${FAKE_BAD_SUM:-}" ]; then echo "0000  setura_0.10.0_linux_amd64.tar.gz" >"${out}"; else cp "${FAKE_STATE}/setura.sum" "${out}"; fi ;;
  *helm-*.sha256sum) f="${out%.sha256sum}"; echo "$( (sha256sum "${f}" 2>/dev/null || shasum -a 256 "${f}") | awk '{print $1}')  helm.tar.gz" >"${out}" ;;
  *) : ;;
esac
exit 0
F
    # Late tools: appear when apt-get / the k3s / helm installers run.
    for t in podman git update-ca-certificates fluxctl; do
        w "${late}/${t}" <<'F'
#!/bin/sh
echo "$(basename "$0") $*" >>"${FAKE_STATE}/calls.log"
case "$(basename "$0"):$1" in
  podman:save) echo "$2" ;;
  git:clone) mkdir -p "$4" && touch "$4/Cargo.toml" ;;
esac
exit 0
F
    done
    w "${late}/setfacl" <<'F'
#!/bin/sh
echo "setfacl $*" >>"${FAKE_STATE}/calls.log"
case "$*" in *-d*) touch "${FAKE_STATE}/acl_default" ;; *) touch "${FAKE_STATE}/acl_user" ;; esac
F
    w "${late}/getfacl" <<'F'
#!/bin/sh
[ -e "${FAKE_STATE}/acl_user" ] && echo "user:65532:rwx"
[ -e "${FAKE_STATE}/acl_default" ] && echo "default:user:65532:rwx"
exit 0
F
    w "${late}-setura" <<'F'
#!/bin/sh
echo "setura $*" >>"${FAKE_STATE}/calls.log"
echo "# fake-setura-manifest"
echo "token: SETURA-ADMIN-TOKEN-VALUE"
F
    w "${late}/helm" <<'F'
#!/bin/sh
echo "helm $*" >>"${FAKE_STATE}/calls.log"
case "$*" in
  template*) echo "# fake-console-gateway"; for a in "$@"; do case "$a" in console.gateway.*|service.port=*) echo "# $a" ;; esac; done; exit 0 ;;
  *"list "*) [ -e "${FAKE_STATE}/kairon_installed" ] && echo kairon; exit 0 ;;
  *"upgrade --install kairon"*)
      touch "${FAKE_STATE}/kairon_installed"
      mkdir -p "${FAKE_STATE}/secrets/kairon-system"; echo "token=console-token-value" >"${FAKE_STATE}/secrets/kairon-system/kairon-console-token" ;;
  *"uninstall kairon"*) rm -f "${FAKE_STATE}/kairon_installed" ;;
esac
exit 0
F
    # The cluster: a tiny stateful stand-in for `k3s kubectl|ctr|crictl`.
    w "${late}/k3s" <<'F'
#!/bin/bash
S="${FAKE_STATE}"
echo "k3s $*" >>"$S/calls.log"
sub="$1"; shift
ns=""; args=()
while [ $# -gt 0 ]; do case "$1" in -n) ns="$2"; shift ;; --kubeconfig) shift ;; *) args+=("$1") ;; esac; shift; done
set -- "${args[@]}"
case "$sub" in
  ctr)
    if [ "$1 $2" = "images ls" ]; then cat "$S/images" 2>/dev/null; exit 0; fi
    if [ "$1 $2" = "images import" ]; then cat >>"$S/images"; exit 0; fi ;;
  crictl)
    [ "$1" = pull ] || exit 0
    [ -n "${FAKE_PULL_FAIL:-}" ] && { echo "image not found" >&2; exit 1; }
    echo "$2" >>"$S/images"; exit 0 ;;
  kubectl)
    verb="$1"; shift
    case "$verb" in
      get)
        kind="$1"; name="$2"
        case "$kind" in
          gatewayclass)
            [ -e "$S/setura_class" ] || exit 0
            case "$*" in
              *range*) echo "other example.com/other"; echo "$(cat "$S/setura_class") zyvor.dev/setura-gateway" ;;
              *) [ -n "${FAKE_SETURA_BROKEN:-}" ] || printf True ;;
            esac
            exit 0 ;;
          crd) [ -e "$S/crd_${name%%.*}" ]; exit $? ;;
          service)
            case "$*" in
              *spec.type*) if [ -e "$S/setura_nodeport" ]; then printf NodePort; else printf LoadBalancer; fi ;;
              *nodePort*) printf 30443 ;;
            esac
            exit 0 ;;
          gateway|httproute|backendtlspolicy)
            g="$S/gw_applied.yaml"; [ -f "$g" ] || exit 1
            val() { sed -n "s/^# console\.gateway\.$1=//p" "$g"; }
            case "$*" in
              *conditions*) if [ -n "${FAKE_ROUTE_REFUSED:-}" ]; then printf False; else printf True; fi ;;
              *hostname*) val host ;;
              *certificateRefs*) val tlsSecretName ;;
              *requestRedirect*) val publicHttpsPort ;;
            esac
            exit 0 ;;
          configmap) cat "$S/ca_applied.crt" 2>/dev/null; exit $? ;;
          nodes) [ -e "$S/k3s_installed" ] || exit 1; echo "testhost Ready control-plane 1d v1.35"; exit 0 ;;
          namespace) [ -e "$S/ns_$name" ]; exit $? ;;
          secret)
            f="$S/secrets/$ns/$name"; [ -f "$f" ] || exit 1
            case "$*" in *jsonpath*)
              key="$(printf '%s' "$*" | sed -n 's/.*{\.data\.\([^}]*\)}.*/\1/p')"
              val="$(sed -n "s/^$key=//p" "$f")"
              case "$key" in tls*) printf '%s' "$val" ;; *) printf '%s' "$val" | base64 | tr -d '\n' ;; esac ;; esac
            exit 0 ;;
          deployment)
            [ -e "$S/deploy_$name" ] || exit 1
            case "$*" in *readyReplicas*) printf 1 ;; *image*) cat "$S/deploy_$name" ;; esac
            exit 0 ;;
        esac ;;
      create)
        if [ "$1" = namespace ]; then echo "ns:$2"; exit 0; fi
        if [ "$1" = configmap ]; then
          for a in "$@"; do case "$a" in --from-file=ca.crt=*) cp "${a#--from-file=ca.crt=}" "$S/ca_pending.crt" ;; esac; done
          echo "# fake-ca-configmap"; exit 0
        fi
        in="$(cat)"; name="$(printf '%s\n' "$in" | sed -n 's/^  name: //p' | head -n1)"
        mkdir -p "$S/secrets/$ns"
        printf '%s\n' "$in" | sed -n 's/^  \([A-Za-z0-9_.-]*\): "\(.*\)"$/\1=\2/p' >"$S/secrets/$ns/$name"
        exit 0 ;;
      apply)
        case "$*" in
          *standard-install.yaml*) touch "$S/crd_gateways" "$S/crd_backendtlspolicies"; exit 0 ;;
        esac
        if [ "$1" = "-f" ] && [ -f "$2" ]; then
          if grep -q fake-setura-manifest "$2"; then echo setura >"$S/setura_class"; touch "$S/setura_nodeport"
          elif grep -q fake-ca-configmap "$2"; then cp "$S/ca_pending.crt" "$S/ca_applied.crt"
          elif grep -q fake-console-gateway "$2"; then cp "$2" "$S/gw_applied.yaml"
          fi
          exit 0
        fi
        if [ "$2" = "-" ]; then
          in="$(cat)"; printf '%s\n' "$in" >"$S/applied_last.yaml"
          case "$in" in ns:*) touch "$S/ns_${in#ns:}"; exit 0 ;; esac
          img="$(printf '%s\n' "$in" | sed -n 's/^ *image: \(.*veyron[a-z-]*:.*\)$/\1/p' | tail -n1)"
          echo "$img" >"$S/deploy_veyron-api"; cp "$S/applied_last.yaml" "$S/applied_api.yaml"
        fi
        exit 0 ;;
      delete) [ "$1" = secret ] && rm -f "$S/secrets/$ns/$2"; exit 0 ;;
      label|rollout) exit 0 ;;
    esac ;;
esac
exit 0
F
}

# new_world NAME → sets up an isolated fake server that passes preflight; exports the environment.
new_world() {
    W="${WORK}/$1"; mkdir -p "${W}"
    export FAKE_STATE="${W}/state" FAKE_BIN="${W}/bin" FAKE_LATE="${W}/late"
    export VEYRON_ROOT="${W}/root"
    mkdir -p "${FAKE_STATE}" "${VEYRON_ROOT}"/{proc,dev,etc/apparmor.d,var/lib/fluxvm,var/log}
    : >"${FAKE_STATE}/calls.log"
    make_fakes "${FAKE_BIN}" "${FAKE_LATE}"
    printf 'ID=ubuntu\nVERSION_ID="26.04"\n' >"${VEYRON_ROOT}/etc/os-release"
    printf 'flags : fpu vme vmx sse\n' >"${VEYRON_ROOT}/proc/cpuinfo"
    printf 'MemTotal:       16384000 kB\n' >"${VEYRON_ROOT}/proc/meminfo"
    : >"${VEYRON_ROOT}/dev/kvm"
    cat >"${VEYRON_ROOT}/etc/apparmor.d/fluxvm" <<'AA'
profile fluxctl /usr/local/bin/fluxctl flags=(attach_disconnected) {
  /usr/bin/{getopt,cat,cp,mv,mkdir,mktemp,sed,tar,truncate,id,file,mcopy,genisoimage,xorriso} rix,
  /usr/sbin/mkfs.vfat rix,
}
profile fluxvm /usr/local/bin/fluxvm flags=(attach_disconnected) {
  /usr/bin/{getopt,cat,cp,mv,mkdir,mktemp,sed,tar,truncate,id,file,mcopy,genisoimage,xorriso} rix,
  /usr/sbin/mkfs.vfat rix,
}
AA
    export PATH="${FAKE_BIN}:${PATH_ORIG}"
    export VEYRON_FAKE_UID=0 VEYRON_FAKE_ARCH=x86_64 VEYRON_POLL_INTERVAL=0 VEYRON_POLL_CAP=2
    export VEYRON_ADDRESS=203.0.113.5 NO_COLOR=1
    unset FAKE_NO_NET FAKE_PULL_FAIL FAKE_DISK_KB FAKE_APPARMOR_RC VEYRON_IMAGE VEYRON_VERSION
    unset FAKE_SETURA_BROKEN FAKE_ROUTE_REFUSED FAKE_BAD_SUM VEYRON_GATEWAY_HOST VEYRON_GATEWAY_TLS_SECRET VEYRON_GATEWAY_PUBLIC_PORT
    LOG="${VEYRON_ROOT}/var/log/veyron-install.log"
}

# The host may already ship tools the installer is meant to install (GitHub's Ubuntu runners have podman, helm,
# setfacl, ...). Hide them behind a symlink copy of PATH, or the installer skips steps and never sees the fakes.
HOSTBIN="${WORK}/hostbin"; mkdir -p "${HOSTBIN}"
IFS=':' read -r -a HOST_DIRS <<<"${PATH}"
for d in "${HOST_DIRS[@]}"; do
    case "${d}" in /*) ln -s "${d}"/* "${HOSTBIN}/" 2>/dev/null ;; esac   # first directory wins, as on PATH
done
for t in podman git update-ca-certificates setfacl getfacl helm k3s kubectl fluxctl setura; do rm -f "${HOSTBIN}/${t}"; done
PATH_ORIG="${HOSTBIN}"
inst() { OUT="$(bash "${INSTALL}" "$@" 2>&1)"; RC=$?; }

# ---------------------------------------------------------------------------------------------- tests
echo "flag parsing"
new_world flags
inst --help;                  assert_eq "--help exits 0" "${RC}" 0; assert_contains "--help lists --check" "${OUT}" "--check"
inst --bogus;                 assert_eq "unknown flag exits 64" "${RC}" 64; assert_contains "unknown flag is named" "${OUT}" "Unknown option: --bogus"
inst --version;               assert_eq "--version without value exits 64" "${RC}" 64
inst --port abc;              assert_eq "non-numeric --port exits 64" "${RC}" 64
inst --port 80;               assert_eq "out-of-range --port exits 64" "${RC}" 64
assert_nofile "bad flags changed nothing" "${VEYRON_ROOT}/var/lib/veyron-installer"

echo "curl | bash bootstrap"
new_world pipe
mkdir -p "${W}/pkg/veyron-main"
cp -R "${HERE}/.." "${W}/pkg/veyron-main/scripts"; cp "${HERE}/../../Cargo.toml" "${W}/pkg/veyron-main/"
export FAKE_PKG="${W}/pkg"
OUT="$(bash -s -- --help <"${INSTALL}" 2>&1)"; RC=$?
assert_eq "piped run fetches the files and runs" "${RC}" 0
assert_contains "piped run reaches --help" "${OUT}" "--build-from-source"
assert_file "source unpacked under the state dir" "${VEYRON_ROOT}/var/lib/veyron-installer/src/scripts/install.sh"

echo "preflight failures (nothing may be installed)"
pf() { # NAME EXPECT [setup-command...]  — each failing world must stop, explain, and install nothing
    local name="$1" expect="$2"; shift 2
    new_world "pf-${name}"; "$@"
    inst --yes
    assert_eq "${name}: stops with failure" "${RC}" 1
    assert_contains "${name}: plain-English message" "${OUT}" "${expect}"
    assert_eq "${name}: nothing installed" "$(calls 'apt-get install')" 0
}
s_not_root()  { export VEYRON_FAKE_UID=1000; }
s_no_virt()   { rm -f "${VEYRON_ROOT}/dev/kvm"; printf 'flags : fpu vme sse\n' >"${VEYRON_ROOT}/proc/cpuinfo"; }
s_kvm_off()   { rm -f "${VEYRON_ROOT}/dev/kvm"; }
s_low_ram()   { printf 'MemTotal:       4096000 kB\n' >"${VEYRON_ROOT}/proc/meminfo"; }
s_low_disk()  { export FAKE_DISK_KB=10000000; }
s_arm()       { export VEYRON_FAKE_ARCH=aarch64; }
s_fedora()    { printf 'ID=fedora\nVERSION_ID="42"\n' >"${VEYRON_ROOT}/etc/os-release"; }
s_port_busy() { echo 'LISTEN 0 511 0.0.0.0:443 0.0.0.0:* users:(("nginx",pid=812,fd=6))' >"${FAKE_STATE}/ss.txt"; }
s_no_net()    { export FAKE_NO_NET=1; }
pf not-root "administrator" s_not_root
pf no-virt "Virtualization is switched off in the BIOS; turn on Intel VT-x or AMD-V" s_no_virt
pf kvm-missing "/dev/kvm is missing" s_kvm_off
pf low-ram "at least 8 GB is needed" s_low_ram
pf low-disk "at least 40 GB is needed" s_low_disk
pf wrong-arch "aarch64" s_arm
pf wrong-os "not supported" s_fedora
pf port-busy "Port 443 is already used by another program (nginx)" s_port_busy
pf no-internet "cannot reach" s_no_net

new_world pf-warn
printf 'MemTotal:       8192000 kB\n' >"${VEYRON_ROOT}/proc/meminfo"
inst --check
assert_contains "8 GB passes with a warning" "${OUT}" "16 GB or more is recommended"
new_world pf-ours
echo 'LISTEN 0 4096 *:6443 *:* users:(("k3s-server",pid=1,fd=7))' >"${FAKE_STATE}/ss.txt"
inst --check
assert_absent "our own k3s on 6443 is not a conflict" "${OUT}" "Port 6443 is already used"

echo "fresh install"
new_world fresh
inst --yes
assert_eq "fresh install exits 0" "${RC}" 0
assert_contains "prints the URL" "${OUT}" "https://203.0.113.5:30151/console"
assert_match "prints a grouped setup code" "${OUT}" "Setup code:  [2-9A-HJ-NP-Z]{4}-[2-9A-HJ-NP-Z]{4}"
CODE="$(printf '%s\n' "${OUT}" | sed -n 's/.*Setup code:  \([A-Z0-9-]*\).*/\1/p')"
assert_eq "code is stored in Secret veyron-setup-code" "$(sed -n 's/^code=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-setup-code")" "${CODE}"
assert_eq "setup code starts unused" "$(sed -n 's/^used=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-setup-code")" "false"
assert_file "veyron-kairon link Secret created" "${FAKE_STATE}/secrets/veyron-system/veyron-kairon"
assert_contains "link points at the node relay" "$(cat "${FAKE_STATE}/secrets/veyron-system/veyron-kairon")" "VEYRON_KAIRON_NODE_URL=https://{node_ip}:8090"
assert_file "TLS Secret veyron-tls created" "${FAKE_STATE}/secrets/veyron-system/veyron-tls"
TLS_SUM="$(cksum <"${FAKE_STATE}/secrets/veyron-system/veyron-tls")"
assert_match "TLS Secret holds a certificate and key" "$(cat "${FAKE_STATE}/secrets/veyron-system/veyron-tls")" "tls.crt=.+"
assert_absent "log never contains the TLS key" "$(cat "${LOG}")" "$(sed -n 's/^tls.key=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-tls")"
assert_contains "k3s pinned, no traefik/servicelb" "$(cat "${FAKE_STATE}/calls.log")" "k3s-install v1.35.6+k3s1 | server --disable traefik --disable servicelb"
assert_contains "kairon: dashboard and console on" "$(cat "${FAKE_STATE}/calls.log")" "console.vmSocketDir=/var/lib/fluxvm/instances"
assert_contains "kairon: latest release resolved" "$(cat "${FAKE_STATE}/calls.log")" "--version 0.10.99"
assert_contains "default image is the public one" "$(cat "${FAKE_STATE}/deploy_veyron-api")" "ghcr.io/zyvorai/veyron:"
assert_contains "pull mode uses IfNotPresent" "$(cat "${FAKE_STATE}/applied_api.yaml")" "imagePullPolicy: IfNotPresent"
AA="${VEYRON_ROOT}/etc/apparmor.d/fluxvm"
assert_eq "apparmor: coreutils rule in both profiles" "$(grep -c 'coreutils/\* rix' "${AA}")" 2
assert_eq "apparmor: gnu cp/mv rule in both profiles" "$(grep -c 'gnu{cp,mv} rix' "${AA}")" 2
assert_eq "apparmor profile reloaded" "$(calls 'apparmor_parser -r')" 1
assert_contains "console drop-in written" "$(cat "${VEYRON_ROOT}/etc/systemd/system/fluxvm.service.d/console-acl.conf")" "UMask=0002"
assert_contains "registries file written" "$(cat "${VEYRON_ROOT}/etc/containers/registries.conf.d/10-docker-io.conf")" 'unqualified-search-registries=["docker.io"]'
assert_contains "acl applied for 65532" "$(cat "${FAKE_STATE}/calls.log")" "setfacl -m u:65532:rwx"
assert_contains "image cache chowned to 65532" "$(cat "${FAKE_STATE}/calls.log")" "chown 65532:65532"
assert_contains "state file records the steps" "$(cat "${VEYRON_ROOT}/var/lib/veyron-installer/state")" "k3s=installed"
assert_file "log written" "${LOG}"
API_KEY="$(sed -n 's/^api-key=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-api-key")"
ADMIN_PW="$(sed -n 's/^admin-password=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-api-key")"
assert_absent "output never shows the API key" "${OUT}" "${API_KEY}"
CRED="${VEYRON_ROOT}/root/veyron-admin-credentials.txt"
assert_contains "terminal shows the admin username" "${OUT}" "Username:  admin"
assert_contains "terminal shows the generated admin password" "${OUT}" "Password:  ${ADMIN_PW}"
assert_eq "admin password printed exactly once" "$(printf '%s\n' "${OUT}" | grep -cF "${ADMIN_PW}")" 1
assert_contains "says Save this now" "${OUT}" "Save this now"
assert_contains "mentions the credentials file" "${OUT}" "/root/veyron-admin-credentials.txt"
assert_file "credentials file written" "${CRED}"
assert_eq "credentials file is mode 600" "$(ls -l "${CRED}" | cut -c1-10)" "-rw-------"
assert_contains "credentials file holds the password" "$(cat "${CRED}")" "Password:  ${ADMIN_PW}"
assert_contains "credentials file holds the console URL" "$(cat "${CRED}")" "https://203.0.113.5:30151/console"
assert_absent "log never contains the admin password" "$(cat "${LOG}")" "${ADMIN_PW}"
assert_absent "state file never contains the admin password" "$(cat "${VEYRON_ROOT}/var/lib/veyron-installer/state")" "${ADMIN_PW}"
assert_absent "log never contains the API key" "$(cat "${LOG}")" "${API_KEY}"
assert_absent "log never contains the setup code" "$(cat "${LOG}")" "${CODE}"
assert_absent "log never contains the console token" "$(cat "${LOG}")" "console-token-value"

echo "idempotent re-run"
AA_SUM="$(cksum <"${AA}")"
: >"${FAKE_STATE}/calls.log"
inst --yes
assert_eq "re-run exits 0" "${RC}" 0
assert_contains "re-run says things are in place" "${OUT}" "already in place"
assert_contains "re-run prints the same setup code" "${OUT}" "Setup code:  ${CODE}"
assert_absent "re-run never reprints the admin password" "${OUT}" "${ADMIN_PW}"
assert_absent "re-run does not say Save this now" "${OUT}" "Save this now"
assert_contains "re-run says where the password is saved" "${OUT}" "/root/veyron-admin-credentials.txt"
assert_contains "re-run says how to reset" "${OUT}" "reset-admin-password.sh"
assert_eq "re-run keeps the same admin password Secret" "$(sed -n 's/^admin-password=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-api-key")" "${ADMIN_PW}"
assert_contains "credentials file untouched by re-run" "$(cat "${CRED}")" "Password:  ${ADMIN_PW}"
assert_absent "log (after re-run) never contains the admin password" "$(cat "${LOG}")" "${ADMIN_PW}"
assert_eq "no k3s reinstall" "$(calls 'k3s-install v')" 0
assert_eq "no helm upgrade" "$(calls 'upgrade --install')" 0
assert_eq "no package install" "$(calls 'apt-get install')" 0
assert_eq "no apparmor reload" "$(calls 'apparmor_parser')" 0
assert_eq "apparmor profile untouched" "$(cksum <"${AA}")" "${AA_SUM}"
assert_eq "no podman build" "$(calls 'podman build')" 0
assert_eq "TLS Secret not regenerated on re-run" "$(cksum <"${FAKE_STATE}/secrets/veyron-system/veyron-tls")" "${TLS_SUM}"
assert_eq "one setup-code secret, not recreated" "$(grep -c '^code=' "${FAKE_STATE}/secrets/veyron-system/veyron-setup-code")" 1

echo "repair on re-run (never destroys)"
rm -f "${VEYRON_ROOT}/etc/containers/registries.conf.d/10-docker-io.conf" "${FAKE_STATE}/deploy_veyron-api"
inst --yes
assert_eq "repair exits 0" "${RC}" 0
assert_file "missing registries file restored" "${VEYRON_ROOT}/etc/containers/registries.conf.d/10-docker-io.conf"
assert_file "Veyron redeployed" "${FAKE_STATE}/deploy_veyron-api"
assert_eq "setup code survived the repair" "$(sed -n 's/^code=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-setup-code")" "${CODE}"
assert_eq "kairon not reinstalled" "$(calls 'upgrade --install')" 0

echo "--check"
inst --check
assert_eq "--check exits 0 when healthy" "${RC}" 0
assert_contains "--check says healthy" "${OUT}" "Everything is healthy"
rm -f "${FAKE_STATE}/deploy_veyron-api"
: >"${FAKE_STATE}/calls.log"
inst --check
assert_eq "--check exits 1 when Veyron is down" "${RC}" 1
assert_eq "--check changed nothing" "$(calls 'apply')$(calls 'apt-get install')$(calls 'upgrade --install')" "000"
new_world check-fresh
inst --check
assert_eq "--check on a bare server exits 1" "${RC}" 1
assert_eq "--check installed nothing" "$(calls 'apt-get install')" 0

echo "a cluster that is already there is never installed over"
s_kubeadm() { mkdir -p "${VEYRON_ROOT}/etc/kubernetes"; }
pf kubeadm "Kubernetes is already set up on this server" s_kubeadm
for unit in k3s k3s-agent; do
    new_world "old-${unit}"
    mkdir -p "${VEYRON_ROOT}/etc/systemd/system"; : >"${VEYRON_ROOT}/etc/systemd/system/${unit}.service"
    inst --yes
    assert_eq "${unit} not ready: stops" "${RC}" 1
    assert_contains "${unit} not ready: says why" "${OUT}" "already has a cluster"
    assert_eq "${unit} not ready: not reinstalled" "$(calls 'k3s-install v')" 0
done
new_world old-kubeadm-forced
mkdir -p "${VEYRON_ROOT}/etc/kubernetes"
inst --yes --force
assert_eq "--force still does not install k3s over kubeadm" "$(calls 'k3s-install v')" 0

echo "resume after a failed download"
new_world resume
export FAKE_PULL_FAIL=1
inst --yes
assert_eq "failed image pull stops the install" "${RC}" 1
assert_contains "failure explains --build-from-source" "${OUT}" "--build-from-source"
assert_eq "k3s installed once so far" "$(calls 'k3s-install v')" 1
unset FAKE_PULL_FAIL
inst --yes
assert_eq "second run completes" "${RC}" 0
assert_eq "k3s not installed again" "$(calls 'k3s-install v')" 1
assert_contains "setup code printed" "${OUT}" "Setup code:"

echo "--build-from-source, --image, --port"
new_world build
inst --yes --build-from-source
assert_eq "build exits 0" "${RC}" 0
assert_eq "built the Veyron image with podman" "$(calls 'podman build')" 1
assert_contains "image imported into the cluster" "$(cat "${FAKE_STATE}/images")" "docker.io/library/veyron:"
assert_eq "no registry pull in build mode" "$(calls 'crictl pull')" 0
assert_contains "build mode uses imagePullPolicy Never" "$(cat "${FAKE_STATE}/applied_api.yaml")" "imagePullPolicy: Never"
new_world custom
inst --yes --image registry.example/veyron:custom --port 31999
assert_eq "custom image/port exits 0" "${RC}" 0
assert_contains "custom image used" "$(cat "${FAKE_STATE}/applied_api.yaml")" "image: registry.example/veyron:custom"
assert_contains "custom port in manifest" "$(cat "${FAKE_STATE}/applied_api.yaml")" "nodePort: 31999"
assert_contains "custom port printed" "${OUT}" ":31999/console"
new_world envimg
VEYRON_IMAGE=registry.example/veyron:env VEYRON_VERSION=9.9.9 inst --yes
assert_contains "VEYRON_IMAGE env honoured" "$(cat "${FAKE_STATE}/deploy_veyron-api")" "registry.example/veyron:env"

echo "interrupted install shows the password at the end of the run that finishes"
new_world resume-pw
export FAKE_PULL_FAIL=1
inst --yes
assert_eq "first run fails at the image" "${RC}" 1
assert_absent "failed run printed no password" "${OUT}" "Password:"
unset FAKE_PULL_FAIL
inst --yes
assert_contains "finishing run shows the password" "${OUT}" "Password:  $(sed -n 's/^admin-password=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-api-key")"

echo "existing server from before this feature: no password is reprinted"
new_world legacy-pw
inst --yes
rm -f "${VEYRON_ROOT}/root/veyron-admin-credentials.txt"
LEGACY_PW="$(sed -n 's/^admin-password=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-api-key")"
sed -i.bak '/^admin-credentials=/d' "${VEYRON_ROOT}/var/lib/veyron-installer/state"
inst --yes
assert_absent "no reprint without a first-install marker" "${OUT}" "${LEGACY_PW}"
assert_nofile "no file recreated from an old Secret" "${VEYRON_ROOT}/root/veyron-admin-credentials.txt"
assert_contains "points at the reset script" "${OUT}" "reset-admin-password.sh"

echo "AppArmor rejection is rolled back"
new_world aa-fail
export FAKE_APPARMOR_RC=1
BEFORE="$(cksum <"${VEYRON_ROOT}/etc/apparmor.d/fluxvm")"
inst --yes
assert_eq "rejected profile stops the install" "${RC}" 1
assert_eq "profile restored to the original" "$(cksum <"${VEYRON_ROOT}/etc/apparmor.d/fluxvm")" "${BEFORE}"
unset FAKE_APPARMOR_RC

echo "--uninstall"
new_world uninstall
inst --yes
inst --uninstall </dev/null
assert_eq "uninstall without confirmation refuses" "${RC}" 1
assert_contains "asks for --yes" "${OUT}" "--yes"
inst --uninstall --yes
assert_eq "uninstall --yes exits 0" "${RC}" 0
assert_eq "kairon release removed" "$(calls 'uninstall kairon')" 1
assert_nofile "state directory removed" "${VEYRON_ROOT}/var/lib/veyron-installer"
assert_file "log kept" "${LOG}"
assert_file "VM data directory kept" "${VEYRON_ROOT}/var/lib/fluxvm/instances"

echo "Setura gateway: off by default"
new_world gw-off
inst --yes
assert_eq "plain install exits 0" "${RC}" 0
assert_absent "plain install says nothing about Setura" "${OUT}" "Setura"
assert_eq "plain install touches no gateway objects" "$(calls 'gatewayclass')$(calls 'setura gateway')$(calls 'standard-install')" "000"
assert_nofile "plain install makes no gateway certificate" "${FAKE_STATE}/secrets/veyron-system/veyron-gateway-tls"

echo "Setura gateway: input checks"
new_world gw-args
for bad in 203.0.113.5 https://veyron.example.com veyron.example.com:8443 'Bad_Host' 'a b'; do
    VEYRON_GATEWAY_HOST="${bad}" inst --yes
    assert_eq "host '${bad}' refused" "${RC}" 64
done
VEYRON_GATEWAY_TLS_SECRET=web inst --yes
assert_eq "TLS secret without a host refused" "${RC}" 64
assert_nofile "refused input changed nothing" "${VEYRON_ROOT}/var/lib/veyron-installer"

echo "Setura gateway: cluster without Setura"
new_world gw-fresh
export VEYRON_GATEWAY_HOST=veyron.example.com
inst --yes
assert_eq "gateway install exits 0" "${RC}" 0
C="$(cat "${FAKE_STATE}/calls.log")"
assert_contains "Gateway API definitions installed" "${C}" "apply --server-side -f https://github.com/kubernetes-sigs/gateway-api/releases/download/v1.7.0/standard-install.yaml"
assert_contains "Setura installed as NodePort with fixed ports" "${C}" "setura gateway install --image ghcr.io/zyvorai/zyvor-setura-gateway:0.10.0 --namespace setura-system --service-type NodePort --node-port HTTP=30080,HTTPS=30443"
assert_file "Setura CLI installed" "${VEYRON_ROOT}/usr/local/bin/setura"
assert_absent "log never holds Setura's admin token" "$(cat "${LOG}")" "SETURA-ADMIN-TOKEN-VALUE"
assert_contains "chart template renders the gateway objects" "${C}" "--show-only templates/console-gateway.yaml"
G="$(cat "${FAKE_STATE}/gw_applied.yaml")"
assert_contains "route host" "${G}" "console.gateway.host=veyron.example.com"
assert_contains "self-signed listener certificate used" "${G}" "console.gateway.tlsSecretName=veyron-gateway-tls"
assert_contains "backend port matches deploy/k8s.yaml" "${G}" "service.port=443"
assert_contains "redirect uses the node port" "${G}" "console.gateway.publicHttpsPort=30443"
assert_contains "BackendTLSPolicy CA ConfigMap named" "${G}" "console.gateway.backendTLS.caConfigMapName=veyron-api-ca"
assert_eq "CA ConfigMap holds Veyron's own certificate" "$(cat "${FAKE_STATE}/ca_applied.crt")" "$(sed -n 's/^tls.crt=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-tls" | base64 -d)"
assert_match "gateway certificate names the host" "$(sed -n 's/^tls.crt=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-gateway-tls" | base64 -d | openssl x509 -noout -text)" "DNS:veyron.example.com"
assert_contains "prints the gateway URL" "${OUT}" "https://veyron.example.com:30443/console"
assert_contains "NodePort URL still printed" "${OUT}" "https://203.0.113.5:30151/console"

GW_SUM="$(cksum <"${FAKE_STATE}/secrets/veyron-system/veyron-gateway-tls")"
: >"${FAKE_STATE}/calls.log"
inst --yes
assert_eq "gateway re-run exits 0" "${RC}" 0
assert_eq "re-run does not reinstall Setura" "$(calls 'setura gateway install')" 0
assert_eq "re-run does not re-render" "$(calls 'show-only')" 0
assert_eq "re-run keeps the gateway certificate" "$(cksum <"${FAKE_STATE}/secrets/veyron-system/veyron-gateway-tls")" "${GW_SUM}"
inst --check
assert_eq "--check with the gateway healthy" "${RC}" 0
assert_contains "--check lists the gateway" "${OUT}" "Console through the gateway"

export VEYRON_GATEWAY_HOST=other.example.com
inst --yes
assert_eq "changing the host exits 0" "${RC}" 0
assert_contains "new host applied" "$(cat "${FAKE_STATE}/gw_applied.yaml")" "console.gateway.host=other.example.com"
assert_match "self-signed certificate remade for the new host" "$(sed -n 's/^tls.crt=//p' "${FAKE_STATE}/secrets/veyron-system/veyron-gateway-tls" | base64 -d | openssl x509 -noout -text)" "DNS:other.example.com"

echo "Setura gateway: cluster that already has Setura"
new_world gw-existing
echo shared-setura >"${FAKE_STATE}/setura_class"; touch "${FAKE_STATE}/crd_gateways" "${FAKE_STATE}/crd_backendtlspolicies"
export VEYRON_GATEWAY_HOST=veyron.example.com
inst --yes
assert_eq "exits 0" "${RC}" 0
assert_eq "existing Setura left alone" "$(calls 'setura gateway install')$(calls 'standard-install')" "00"
assert_contains "uses the existing class" "$(cat "${FAKE_STATE}/gw_applied.yaml")" "console.gateway.gatewayClassName=shared-setura"
assert_contains "LoadBalancer Setura: default HTTPS port" "${OUT}" "https://veyron.example.com/console"

new_world gw-broken
echo setura >"${FAKE_STATE}/setura_class"
export VEYRON_GATEWAY_HOST=veyron.example.com FAKE_SETURA_BROKEN=1
inst --yes
assert_eq "broken foreign Setura stops the install" "${RC}" 1
assert_eq "and is not reinstalled over" "$(calls 'setura gateway install')" 0

echo "Setura gateway: refusals"
new_world gw-oldcrd
touch "${FAKE_STATE}/crd_gateways"
export VEYRON_GATEWAY_HOST=veyron.example.com
inst --yes
assert_eq "CRDs without BackendTLSPolicy stop the install" "${RC}" 1
assert_contains "explains why" "${OUT}" "no BackendTLSPolicy"
assert_eq "existing CRDs not replaced" "$(calls 'standard-install')" 0

new_world gw-sum
export VEYRON_GATEWAY_HOST=veyron.example.com FAKE_BAD_SUM=1
inst --yes
assert_eq "checksum mismatch stops the install" "${RC}" 1
assert_nofile "unverified Setura not installed" "${VEYRON_ROOT}/usr/local/bin/setura"

new_world gw-mysecret
export VEYRON_GATEWAY_HOST=veyron.example.com VEYRON_GATEWAY_TLS_SECRET=web-cert
inst --yes
assert_eq "missing TLS secret stops the install" "${RC}" 1
assert_contains "says how to create it" "${OUT}" "create secret tls web-cert"
echo "tls.crt=eA==" >"${FAKE_STATE}/secrets/veyron-system/web-cert"
inst --yes
assert_eq "completes once the secret exists" "${RC}" 0
assert_contains "listener uses your secret" "$(cat "${FAKE_STATE}/gw_applied.yaml")" "console.gateway.tlsSecretName=web-cert"
assert_nofile "no self-signed certificate made" "${FAKE_STATE}/secrets/veyron-system/veyron-gateway-tls"

new_world gw-refused
export VEYRON_GATEWAY_HOST=veyron.example.com FAKE_ROUTE_REFUSED=1
inst --yes
assert_eq "route not accepted stops the install" "${RC}" 1
assert_contains "points at describe" "${OUT}" "describe gateway,httproute,backendtlspolicy"
unset VEYRON_GATEWAY_HOST

echo
echo "passed: ${PASS}  failed: ${FAIL}"
[ "${FAIL}" = 0 ]
