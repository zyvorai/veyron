# shellcheck shell=bash
# shellcheck disable=SC2034  # STEP_HINT is read by common.sh
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# stack.sh — k3s, Helm, FluxVM, Kairon and Veyron, and the links between them. verify_X / apply_X pairs for the step
# runner in common.sh. Needs these set by install.sh: REPO_DIR, NAMESPACE, NODE_PORT, VEYRON_VERSION, VEYRON_IMAGE,
# VEYRON_OPERATOR_IMAGE, BUILD_FROM_SOURCE, KAIRON_VERSION, FLUXVM_VERSION, K3S_VERSION, HELM_VERSION.

FLUXVM_INSTALL_URL="${FLUXVM_INSTALL_URL:-https://zyvorai.github.io/zyvor-fluxvm/install.sh}"
K3S_INSTALL_URL="${K3S_INSTALL_URL:-https://get.k3s.io}"
KAIRON_CHART="${KAIRON_CHART:-oci://ghcr.io/zyvorai/charts/kairon}"
KAIRON_NS=kairon-system
FLUXVM_READY_URL="${FLUXVM_READY_URL:-http://127.0.0.1:7788/readyz}"
# Used only when GitHub's "latest release" cannot be read.
DEFAULT_KAIRON_VERSION="0.10.11"

_tmpdir() { mktemp -d "${TMPDIR:-/tmp}/veyron-install.XXXXXX"; }

kubevirt_present() { kc get crd virtualmachines.kubevirt.io >/dev/null 2>&1; }

# ---------------------------------------------------------------- k3s (the cluster; internal detail)
verify_k3s() {
    have k3s && kc get nodes --no-headers 2>/dev/null | grep -q ' Ready'
}
_k3s_ready() { kc get nodes --no-headers 2>/dev/null | grep -q ' Ready'; }
apply_k3s() {
    local d; d="$(_tmpdir)"
    STEP_HINT="Check that this server can reach ${K3S_INSTALL_URL}, then run this command again."
    run curl -fsSL "${K3S_INSTALL_URL}" -o "${d}/k3s-install.sh" || return 1
    # No bundled ingress or load balancer: Veyron is reached on its own port, and ports 80/443 stay free for you.
    INSTALL_K3S_VERSION="${K3S_VERSION}" INSTALL_K3S_EXEC="server --disable traefik --disable servicelb" \
        run sh "${d}/k3s-install.sh" || return 1
    rm -rf "${d}"
    export PATH="/usr/local/bin:${PATH}"
    poll 60 _k3s_ready
}

# ---------------------------------------------------------------- Helm
verify_helm() { have helm; }
apply_helm() {
    local arch d tgz base
    case "${VEYRON_FAKE_ARCH:-$(uname -m)}" in aarch64|arm64) arch=arm64 ;; *) arch=amd64 ;; esac
    d="$(_tmpdir)"; tgz="helm-${HELM_VERSION}-linux-${arch}.tar.gz"; base="${HELM_BASE_URL:-https://get.helm.sh}"
    STEP_HINT="Check that this server can reach get.helm.sh, then run this command again."
    run curl -fsSL "${base}/${tgz}" -o "${d}/${tgz}" || return 1
    run curl -fsSL "${base}/${tgz}.sha256sum" -o "${d}/${tgz}.sha256sum" || return 1
    local want got
    want="$(awk '{print $1}' "${d}/${tgz}.sha256sum")"
    got="$( (sha256sum "${d}/${tgz}" 2>/dev/null || shasum -a 256 "${d}/${tgz}") | awk '{print $1}')"
    if [ -z "${want}" ] || [ "${want}" != "${got}" ]; then
        STEP_HINT="The downloaded Helm file did not match its checksum, so it was not installed. Run this again; if it repeats, the network may be altering downloads."
        return 1
    fi
    run tar -xzf "${d}/${tgz}" -C "${d}" || return 1
    mkdir -p "${ROOT}/usr/local/bin"
    run install -m 0755 "${d}/linux-${arch}/helm" "${ROOT}/usr/local/bin/helm" || return 1
    rm -rf "${d}"
}

# ---------------------------------------------------------------- FluxVM (runs the virtual machines)
_fluxvm_ready() { curl -fsS --max-time 5 -o /dev/null "${FLUXVM_READY_URL}" 2>/dev/null; }
verify_fluxvm() {
    have fluxctl && systemctl is-active --quiet fluxvm 2>/dev/null && _fluxvm_ready
}
apply_fluxvm() {
    local d; d="$(_tmpdir)"
    STEP_HINT="FluxVM ${FLUXVM_VERSION} could not be downloaded or started. If it says the release was not found, it is not published yet: set FLUXVM_VERSION to a published version. Details: ${LOG_FILE}"
    run curl -fsSL "${FLUXVM_INSTALL_URL}" -o "${d}/fluxvm-install.sh" || return 1
    run bash "${d}/fluxvm-install.sh" --version "${FLUXVM_VERSION}" --prefix /usr/local --service --yes --no-selftest --no-image || return 1
    rm -rf "${d}"
    run systemctl enable --now fluxvm || true
    poll 24 _fluxvm_ready
}

# ---------------------------------------------------------------- Kairon (schedules machines onto FluxVM)
resolve_kairon_version() {
    [ -n "${KAIRON_VERSION:-}" ] && { printf '%s' "${KAIRON_VERSION#v}"; return; }
    local tag
    tag="$(curl -fsS --max-time 15 https://api.github.com/repos/zyvorai/zyvor-kairon/releases/latest 2>/dev/null \
        | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v\{0,1\}\([^"]*\)".*/\1/p' | head -n1)"
    printf '%s' "${tag:-${DEFAULT_KAIRON_VERSION}}"
}
verify_kairon() {
    have helm && hc list -n "${KAIRON_NS}" -q --deployed 2>/dev/null | grep -qx kairon \
        && kc -n "${KAIRON_NS}" get secret kairon-console-token >/dev/null 2>&1
}
apply_kairon() {
    local ver node
    ver="$(resolve_kairon_version)"
    _log "Kairon chart version ${ver}"
    node="$(hostname | tr '[:upper:]' '[:lower:]')"
    run kc label node "${node}" kairon.zyvor.dev/capable=true --overwrite \
        || run kc label nodes --all kairon.zyvor.dev/capable=true --overwrite || return 1
    STEP_HINT="Kairon (version ${ver}) could not be installed from ${KAIRON_CHART}. Details: ${LOG_FILE}"
    run hc upgrade --install kairon "${KAIRON_CHART}" --version "${ver}" -n "${KAIRON_NS}" --create-namespace \
        --set "node.imageCacheDir=/var/lib/kairon-node/image-cache" \
        --set ui.enabled=true --set ui.auth.wellKnownDefault=false \
        --set console.enabled=true --set "console.vmSocketDir=/var/lib/fluxvm/instances" \
        --wait --timeout 10m
}

# ---------------------------------------------------------------- Veyron image (download, or build here)
_image_present() { k3s ctr -n k8s.io images ls -q 2>/dev/null | grep -qxF "$1"; }
verify_veyron_image() {
    _image_present "${VEYRON_IMAGE}" || return 1
    if kubevirt_present; then _image_present "${VEYRON_OPERATOR_IMAGE}" || return 1; fi
    return 0
}
_import_image() { podman save "$1" | k3s ctr -n k8s.io images import - >>"${LOG_FILE}" 2>&1; }
_guestkit_ref() { sed -n 's/^[[:space:]]*GUESTKIT_REF:[[:space:]]*\([0-9a-f]*\).*/\1/p' "${REPO_DIR}/.github/workflows/ci.yml" | head -n1; }
_build_images() {
    local mem_mib ref virt
    mem_mib="$(awk '/^(MemTotal|SwapTotal):/{s+=$2} END{print int(s/1024)}' "${MEMINFO}" 2>/dev/null)"
    if [ "${mem_mib:-0}" -lt 10000 ]; then
        warn "Building needs about 12 GB of memory (including swap); this server has $((${mem_mib:-0} / 1024)) GB. The build may stop part-way."
        hint "If it fails with 'could not compile', add swap space and run this command again."
    fi
    say "     Building Veyron on this server. This takes about 45 minutes; it is safe to leave it running."
    if [ ! -f "${REPO_DIR}/guestkit/Cargo.toml" ]; then
        ref="$(_guestkit_ref)"
        run git clone https://github.com/zyvorai/zyvor-guestkit.git "${REPO_DIR}/guestkit" || return 1
        [ -n "${ref}" ] && { run git -C "${REPO_DIR}/guestkit" checkout "${ref}" || return 1; }
    fi
    virt="$(bash -c 'source "$1" && echo "$KUBEVIRT_VERSION"' _ "${REPO_DIR}/scripts/cluster/versions.env")"
    ( cd "${REPO_DIR}" && BUILDAH_FORMAT=docker run podman build --build-arg "VIRTCTL_VERSION=${virt}" -t "${VEYRON_IMAGE}" . ) || return 1
    _import_image "${VEYRON_IMAGE}" || return 1
    if kubevirt_present; then
        ( cd "${REPO_DIR}/operator" && BUILDAH_FORMAT=docker run podman build -t "${VEYRON_OPERATOR_IMAGE}" . ) || return 1
        _import_image "${VEYRON_OPERATOR_IMAGE}" || return 1
    fi
}
apply_veyron_image() {
    if [ "${BUILD_FROM_SOURCE}" = 1 ]; then
        STEP_HINT="The build failed. See the end of ${LOG_FILE}. A common cause is too little memory; add swap space and run this command again (finished layers are reused)."
        _build_images
    else
        STEP_HINT="The Veyron image ${VEYRON_IMAGE} could not be downloaded. If it has not been published yet, run again with --build-from-source (about 45 minutes). To use another image: --image REF."
        run k3s crictl pull "${VEYRON_IMAGE}" || return 1
        if kubevirt_present; then run k3s crictl pull "${VEYRON_OPERATOR_IMAGE}" || return 1; fi
    fi
}

# ---------------------------------------------------------------- Veyron configuration (namespace, definitions, secrets)
verify_veyron_config() {
    kc get namespace "${NAMESPACE}" >/dev/null 2>&1 \
        && kc -n "${NAMESPACE}" get secret veyron-api-key >/dev/null 2>&1 \
        && kc -n "${NAMESPACE}" get deployment nats >/dev/null 2>&1
}
_apply_dir() { [ -d "$1" ] && kc apply -f "$1" >>"${LOG_FILE}" 2>&1; return 0; }
_secret_exists() { kc -n "${NAMESPACE}" get secret "$1" >/dev/null 2>&1; }
apply_veyron_config() {
    local op="${REPO_DIR}/operator/config"
    [ -f "${REPO_DIR}/deploy/k8s.yaml" ] || { STEP_HINT="The Veyron files are missing from ${REPO_DIR}."; return 1; }
    kc create namespace "${NAMESPACE}" --dry-run=client -o yaml | kc apply -f - >>"${LOG_FILE}" 2>&1 || return 1
    _apply_dir "${op}/crd/bases"; _apply_dir "${op}/catalog/templates"; _apply_dir "${op}/catalog/profiles"
    local f
    for f in "${op}/rbac/service_account.yaml" "${op}/rbac/role.yaml" "${op}/nats/nats-deployment.yaml"; do
        [ -f "${f}" ] && { run kc apply -f "${f}" || return 1; }
    done
    # Secrets go in by stdin (never on a command line) and only when missing, so a re-run keeps working keys.
    if ! _secret_exists veyron-api-key; then
        _log "creating Secret veyron-api-key (values not logged)"
        state_set admin-credentials new   # the password is shown once, at the end of this install
        kc -n "${NAMESPACE}" create -f - >>"${LOG_FILE}" 2>&1 <<SECRET || return 1
apiVersion: v1
kind: Secret
metadata:
  name: veyron-api-key
type: Opaque
stringData:
  api-key: "$(random_secret 40)"
  jwt-secret: "$(random_secret 48)"
  jwt-issuer: "veyron"
  admin-password: "$(random_secret 24)"
SECRET
    fi
    # The API's self-signed certificate lives in a Secret so it is created once and survives restarts and upgrades
    # (a new cert on every pod start made browsers warn again after every upgrade). Never overwritten.
    _secret_exists veyron-tls || _create_tls_secret || return 1
}

# Create Secret veyron-tls (kubernetes.io/tls): EC prime256v1, 10 years, valid for the in-cluster names, localhost
# and this server's address. Key material goes in by stdin only and the temp dir is removed.
_create_tls_secret() {
    local d addr san crt key
    have openssl || { STEP_HINT="openssl is needed to create the HTTPS certificate."; return 1; }
    d="$(mktemp -d)" || return 1
    addr="$(server_address)"
    case "${addr}" in
        *[!0-9.]*) san="DNS:${addr}" ;;
        *) san="IP:${addr}" ;;
    esac
    _log "creating Secret veyron-tls for ${addr} (key not logged)"
    if ! openssl req -x509 -nodes -days 3650 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
            -keyout "${d}/tls.key" -out "${d}/tls.crt" -subj "/CN=veyron/O=veyron" \
            -addext "subjectAltName=DNS:veyron-api,DNS:veyron-api.${NAMESPACE}.svc,DNS:localhost,IP:127.0.0.1,${san}" \
            >>"${LOG_FILE}" 2>&1; then
        rm -rf "${d}"; return 1
    fi
    crt="$(base64 <"${d}/tls.crt" | tr -d '\n')"; key="$(base64 <"${d}/tls.key" | tr -d '\n')"
    rm -rf "${d}"
    kc -n "${NAMESPACE}" create -f - >>"${LOG_FILE}" 2>&1 <<SECRET
apiVersion: v1
kind: Secret
metadata:
  name: veyron-tls
type: kubernetes.io/tls
data:
  tls.crt: "${crt}"
  tls.key: "${key}"
SECRET
}

# Link Veyron to Kairon's node relay (consoles, exec, logs, snapshots). Lab setup: the relay is HTTPS with a private
# CA, so TLS verification is off; put the CA in the Secret for production. Same Secret scripts/deploy-all-remote.sh makes.
verify_link_kairon() { _secret_exists veyron-kairon; }
apply_link_kairon() {
    local tok
    tok="$(kc -n "${KAIRON_NS}" get secret kairon-console-token -o jsonpath='{.data.token}' 2>/dev/null)"
    [ -n "${tok}" ] || { STEP_HINT="Kairon's console token was not found; re-run once Kairon is healthy."; return 1; }
    kc -n "${NAMESPACE}" create -f - >>"${LOG_FILE}" 2>&1 <<SECRET
apiVersion: v1
kind: Secret
metadata:
  name: veyron-kairon
type: Opaque
stringData:
  VEYRON_KAIRON_NODE_URL: "https://{node_ip}:8090"
  VEYRON_KAIRON_NODE_TLS_INSECURE: "1"
data:
  KAIRON_NODE_CONSOLE_TOKEN: "${tok}"
SECRET
}

# ---------------------------------------------------------------- Veyron API
_manifest() { # $1 file, $2 image, $3 pull policy: print it with our image and port
    sed -e "s#image: docker.io/library/veyron[a-z-]*:.*#image: $2#" \
        -e "s#imagePullPolicy: Never#imagePullPolicy: $3#" \
        -e "s#30151#${NODE_PORT}#g" "$1"
}
_pull_policy() { [ "${BUILD_FROM_SOURCE}" = 1 ] && echo Never || echo IfNotPresent; }
_deploy_image() { kc -n "${NAMESPACE}" get deployment "$1" -o jsonpath='{.spec.template.spec.containers[0].image}' 2>/dev/null; }
_deploy_ready() { [ "$(kc -n "${NAMESPACE}" get deployment "$1" -o jsonpath='{.status.readyReplicas}' 2>/dev/null)" = "1" ]; }
verify_veyron_deploy() {
    [ "$(_deploy_image veyron-api)" = "${VEYRON_IMAGE}" ] && _deploy_ready veyron-api
}
apply_veyron_deploy() {
    _manifest "${REPO_DIR}/deploy/k8s.yaml" "${VEYRON_IMAGE}" "$(_pull_policy)" | kc apply -f - >>"${LOG_FILE}" 2>&1 || return 1
    STEP_HINT="Veyron started but did not become ready in time. Look at: ${LOG_FILE}"
    run kc -n "${NAMESPACE}" rollout status deployment/veyron-api --timeout=300s
}

# The operator manages KubeVirt machines; without KubeVirt it crash-loops, so install it only where KubeVirt exists.
verify_veyron_operator() {
    kubevirt_present || return 0
    [ "$(_deploy_image veyron-operator)" = "${VEYRON_OPERATOR_IMAGE}" ] && _deploy_ready veyron-operator
}
apply_veyron_operator() {
    local f="${REPO_DIR}/operator/config/manager/manager.yaml"
    _manifest "${f}" "${VEYRON_OPERATOR_IMAGE}" "$(_pull_policy)" | kc apply -f - >>"${LOG_FILE}" 2>&1 || return 1
    run kc -n "${NAMESPACE}" rollout status deployment/veyron-operator --timeout=180s
}

# ---------------------------------------------------------------- one-time setup code for the setup wizard
# Secret veyron-setup-code in ${NAMESPACE}: code (XXXX-XXXX), created-at (UTC RFC 3339), used ("false" until the
# wizard sets "true"). Created once; a re-run keeps the same code.
setup_code_value() { kc -n "${NAMESPACE}" get secret veyron-setup-code -o jsonpath='{.data.code}' 2>/dev/null | base64 -d 2>/dev/null; }
setup_code_used() { [ "$(kc -n "${NAMESPACE}" get secret veyron-setup-code -o jsonpath='{.data.used}' 2>/dev/null | base64 -d 2>/dev/null)" = "true" ]; }
verify_setup_code() { [ -n "$(setup_code_value)" ]; }
apply_setup_code() {
    local code; code="$(random_code)"
    kc -n "${NAMESPACE}" create -f - >>"${LOG_FILE}" 2>&1 <<SECRET
apiVersion: v1
kind: Secret
metadata:
  name: veyron-setup-code
  labels:
    app.kubernetes.io/managed-by: veyron-installer
type: Opaque
stringData:
  code: "${code}"
  created-at: "$(date -u +%FT%TZ)"
  used: "false"
SECRET
}

# ---------------------------------------------------------------- first admin sign-in
# The generated admin password lives in Secret veyron-api-key (key admin-password). It is shown on the terminal ONCE (never
# written to the install log) and saved to a root-only file. A re-run never regenerates or reprints it.
CREDENTIALS_FILE="${ROOT}/root/veyron-admin-credentials.txt"
CREDENTIALS_PATH_SHOWN="/root/veyron-admin-credentials.txt"
admin_password_value() { kc -n "${NAMESPACE}" get secret veyron-api-key -o jsonpath='{.data.admin-password}' 2>/dev/null | base64 -d 2>/dev/null; }

# Writes the file (mode 0600). Password goes to the file only, never to the log.
_write_credentials_file() { # $1 url, $2 password
    mkdir -p "$(dirname "${CREDENTIALS_FILE}")" || return 1
    ( umask 077
      {
        printf 'Veyron first sign-in (generated by the installer on %s)\n' "$(date -u +%FT%TZ)"
        printf 'Open:      %s\n' "$1"
        printf 'Username:  admin\n'
        printf 'Password:  %s\n' "$2"
        printf '\nKeep this file private. To choose a new password, run: sudo bash %s/scripts/reset-admin-password.sh\n' "${REPO_DIR}"
      } >"${CREDENTIALS_FILE}" ) || return 1
    chmod 600 "${CREDENTIALS_FILE}"
}

# Prints the sign-in details block. First install: the password, once. Otherwise: where it was saved and how to reset.
print_first_signin() { # $1 console url
    local pw=""
    if [ "$(state_get admin-credentials)" = new ]; then
        pw="$(admin_password_value)"
    fi
    if [ -n "${pw}" ] && _write_credentials_file "$1" "${pw}"; then
        say ""
        say "  Sign in:"
        say "    Username:  admin"
        printf '    Password:  %s\n' "${pw}"   # printed, never logged
        say ""
        say "  Save this now. It is shown only once."
        say "  A copy is saved on this server in ${CREDENTIALS_PATH_SHOWN} (readable by root only)."
        state_set admin-credentials shown
        _log "admin password shown on screen and saved to ${CREDENTIALS_PATH_SHOWN}; value not logged"
    elif [ -n "${pw}" ]; then
        # Could not write the file: still show the password (once) and say the copy failed.
        say ""
        say "  Sign in:  username admin, password below."
        printf '    Password:  %s\n' "${pw}"   # printed, never logged
        say "  Save this now. It is shown only once. (Saving it to ${CREDENTIALS_PATH_SHOWN} failed.)"
        state_set admin-credentials shown
    else
        say ""
        say "  Sign in as admin. The password was shown when this server was first installed."
        [ -f "${CREDENTIALS_FILE}" ] && say "  It is saved in ${CREDENTIALS_PATH_SHOWN} on this server."
        say "  Lost it? Choose a new one with: sudo bash ${REPO_DIR}/scripts/reset-admin-password.sh"
    fi
}

# ---------------------------------------------------------------- wait for health
_veyron_healthy() { curl -fsSk --max-time 5 -o /dev/null "https://127.0.0.1:${NODE_PORT}/api/v1/health" 2>/dev/null; }
wait_for_health() {
    poll 60 _veyron_healthy
}

# ---------------------------------------------------------------- uninstall
do_uninstall() {
    head_line "Removing Veyron"
    say "This removes Veyron and Kairon (and their records of your machines) and, if this installer put them there,"
    say "the cluster and FluxVM. Machine disks and images under /var/lib/fluxvm and /var/lib/kairon-node are NOT deleted."
    if [ "${ASSUME_YES}" != 1 ]; then
        if [ -t 0 ]; then
            printf 'Type YES to continue: '; local a; read -r a
            [ "${a}" = "YES" ] || { say "Nothing was changed."; return 0; }
        else
            die "Refusing to remove things without a confirmation." "Run again with --yes to confirm."
        fi
    fi
    if have k3s; then
        run kc delete namespace "${NAMESPACE}" --ignore-not-found --wait --timeout=180s || true
        have helm && run hc uninstall kairon -n "${KAIRON_NS}" || true
        run kc delete namespace "${KAIRON_NS}" --ignore-not-found --wait --timeout=180s || true
        ok "Veyron and Kairon removed."
    fi
    if [ "$(state_get fluxvm)" = installed ]; then
        local d; d="$(_tmpdir)"
        if run curl -fsSL "${FLUXVM_INSTALL_URL}" -o "${d}/fluxvm-install.sh"; then
            run bash "${d}/fluxvm-install.sh" --prefix /usr/local --service --uninstall || true
        fi
        rm -rf "${d}"
        ok "FluxVM removed (machine disks kept)."
    else
        say "  FluxVM was already on this server before; left alone."
    fi
    if [ "$(state_get k3s)" = installed ] && [ -x "${ROOT}/usr/local/bin/k3s-uninstall.sh" ]; then
        run "${ROOT}/usr/local/bin/k3s-uninstall.sh" || true
        ok "Cluster removed."
    else
        say "  The cluster was already on this server before (or is not ours); left alone."
    fi
    rm -rf "${STATE_DIR}"
    say "Done. The log ${LOG_FILE} was kept."
}
