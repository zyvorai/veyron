# shellcheck shell=bash
# shellcheck disable=SC2034  # STEP_HINT is read by common.sh
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# gateway.sh — optional: serve the console through Setura (Zyvor's Gateway API gateway) at VEYRON_GATEWAY_HOST.
# Only used when that variable is set; docs/setura.md. Setura is installed only if the cluster has none. The Gateway,
# routes and BackendTLSPolicy come from the chart template (charts/veyron/templates/console-gateway.yaml).
# Needs from install.sh: REPO_DIR, NAMESPACE, GATEWAY_HOST, GATEWAY_TLS_SECRET, GATEWAY_PUBLIC_PORT, GATEWAY_HTTP_NODE_PORT,
# GATEWAY_HTTPS_NODE_PORT, SETURA_VERSION, SETURA_IMAGE, GATEWAY_API_VERSION.

SETURA_CONTROLLER="zyvor.dev/setura-gateway"
SETURA_NS=setura-system
SETURA_BASE_URL="${SETURA_BASE_URL:-https://github.com/zyvorai/zyvor-setura-gateway/releases/download}"
GATEWAY_API_BASE_URL="${GATEWAY_API_BASE_URL:-https://github.com/kubernetes-sigs/gateway-api/releases/download}"
SELF_SIGNED_GATEWAY_SECRET=veyron-gateway-tls
GATEWAY_CA_CONFIGMAP=veyron-api-ca

# Secret the HTTPS listener uses: yours, or a self-signed one made here.
gateway_tls_secret() { printf '%s' "${GATEWAY_TLS_SECRET:-${SELF_SIGNED_GATEWAY_SECRET}}"; }

# Name of the first GatewayClass run by Setura (usually "setura"); empty = none.
setura_class() {
    kc get gatewayclass -o jsonpath='{range .items[*]}{.metadata.name}{" "}{.spec.controllerName}{"\n"}{end}' 2>/dev/null \
        | awk -v c="${SETURA_CONTROLLER}" '$2 == c { print $1; exit }'
}
_setura_accepted() {
    local class; class="$(setura_class)"
    [ -n "${class}" ] && [ "$(kc get gatewayclass "${class}" -o jsonpath='{.status.conditions[?(@.type=="Accepted")].status}' 2>/dev/null)" = "True" ]
}

# ---------------------------------------------------------------- Setura itself (only if the cluster has none)
verify_setura() { _setura_accepted; }

_install_setura_cli() {
    local arch d tgz base want got
    have setura && return 0
    case "${VEYRON_FAKE_ARCH:-$(uname -m)}" in aarch64|arm64) arch=arm64 ;; *) arch=amd64 ;; esac
    d="$(_tmpdir)"; tgz="setura_${SETURA_VERSION}_linux_${arch}.tar.gz"; base="${SETURA_BASE_URL}/v${SETURA_VERSION}"
    STEP_HINT="Setura ${SETURA_VERSION} could not be downloaded from ${base}."
    run curl -fsSL "${base}/${tgz}" -o "${d}/${tgz}" || return 1
    run curl -fsSL "${base}/checksums.txt" -o "${d}/checksums.txt" || return 1
    want="$(awk -v f="${tgz}" '$2 == f || $2 == "*" f { print $1 }' "${d}/checksums.txt")"
    got="$( (sha256sum "${d}/${tgz}" 2>/dev/null || shasum -a 256 "${d}/${tgz}") | awk '{print $1}')"
    if [ -z "${want}" ] || [ "${want}" != "${got}" ]; then
        STEP_HINT="The downloaded Setura file did not match its checksum, so it was not installed."
        return 1
    fi
    run tar -xzf "${d}/${tgz}" -C "${d}" || return 1
    local bin; bin="$(find "${d}" -type f -name setura | head -n1)"
    [ -n "${bin}" ] || { STEP_HINT="The Setura archive did not contain the setura program."; return 1; }
    mkdir -p "${ROOT}/usr/local/bin"
    run install -m 0755 "${bin}" "${ROOT}/usr/local/bin/setura" || return 1
    rm -rf "${d}"
}

apply_setura() {
    # A Setura that someone else installed is never reinstalled or changed, only waited for.
    if [ -n "$(setura_class)" ] && [ "$(state_get setura-ours)" != yes ]; then
        STEP_HINT="This cluster already has Setura but its GatewayClass is not Accepted. Fix that installation (kubectl get gatewayclass; setura gateway status), then run this again."
        poll 24 _setura_accepted
        return
    fi
    if ! kc get crd gateways.gateway.networking.k8s.io >/dev/null 2>&1; then
        STEP_HINT="The Gateway API definitions (${GATEWAY_API_VERSION}) could not be installed."
        run kc apply --server-side -f "${GATEWAY_API_BASE_URL}/${GATEWAY_API_VERSION}/standard-install.yaml" || return 1
    fi
    _require_backend_tls_crd || return 1
    _install_setura_cli || return 1
    state_set setura-ours yes
    STEP_HINT="Setura could not be installed. If a port is taken, set VEYRON_GATEWAY_HTTP_PORT / VEYRON_GATEWAY_HTTPS_PORT. Details: ${LOG_FILE}"
    local d; d="$(_tmpdir)"
    # NodePort: this installer's cluster has no load balancer. "Local" keeps the browser's address visible to Setura.
    # The manifest holds Setura's admin token, so it stays in a private temp file and out of the log.
    ( umask 077
      setura gateway install --image "${SETURA_IMAGE}" --namespace "${SETURA_NS}" --service-type NodePort \
          --node-port "HTTP=${GATEWAY_HTTP_NODE_PORT},HTTPS=${GATEWAY_HTTPS_NODE_PORT}" --external-traffic-policy Local \
          >"${d}/setura.yaml" 2>>"${LOG_FILE}" ) || { rm -rf "${d}"; return 1; }
    run kc apply -f "${d}/setura.yaml" || { rm -rf "${d}"; return 1; }
    rm -rf "${d}"
    run kc -n "${SETURA_NS}" rollout status deployment/setura-gateway --timeout=180s || return 1
    poll 24 _setura_accepted
}

_require_backend_tls_crd() {
    kc get crd backendtlspolicies.gateway.networking.k8s.io >/dev/null 2>&1 && return 0
    STEP_HINT="This cluster's Gateway API definitions are too old (no BackendTLSPolicy), and this installer does not replace them. Upgrade them to ${GATEWAY_API_VERSION} or newer, then run this again."
    return 1
}

# ---------------------------------------------------------------- the console behind Setura
# The port a browser uses for HTTPS: VEYRON_GATEWAY_PUBLIC_PORT, else Setura's NodePort for 443, else 443.
gateway_public_port() {
    if [ -n "${GATEWAY_PUBLIC_PORT}" ]; then printf '%s' "${GATEWAY_PUBLIC_PORT}"; return; fi
    local type port=""
    type="$(kc -n "${SETURA_NS}" get service setura-gateway -o jsonpath='{.spec.type}' 2>/dev/null)"
    if [ "${type}" = NodePort ]; then
        port="$(kc -n "${SETURA_NS}" get service setura-gateway -o jsonpath='{.spec.ports[?(@.port==443)].nodePort}' 2>/dev/null)"
    fi
    printf '%s' "${port:-443}"
}
gateway_url() {
    local port; port="$(gateway_public_port)"
    if [ "${port}" = 443 ]; then printf 'https://%s/console' "${GATEWAY_HOST}"
    else printf 'https://%s:%s/console' "${GATEWAY_HOST}" "${port}"; fi
}

_veyron_cert_pem() { kc -n "${NAMESPACE}" get secret veyron-tls -o jsonpath='{.data.tls\.crt}' 2>/dev/null | base64 -d 2>/dev/null; }
_cert_matches() { # $1 PEM text, $2 DNS name that must be listed in the certificate (no -checkhost: older tools lack it)
    printf '%s\n' "$1" | openssl x509 -noout -text 2>/dev/null | tr ',' '\n' | sed 's/^[[:space:]]*//' | grep -qxF "DNS:$2"
}
_jp() { kc -n "${NAMESPACE}" get "$1" "$2" -o jsonpath="$3" 2>/dev/null; }
_gateway_accepted() {
    case "$(_jp httproute veyron-api-console '{.status.parents[*].conditions[?(@.type=="Accepted")].status}')" in *True*) ;; *) return 1 ;; esac
    case "$(_jp httproute veyron-api-console '{.status.parents[*].conditions[?(@.type=="ResolvedRefs")].status}')" in *True*) ;; *) return 1 ;; esac
    # Without an accepted BackendTLSPolicy the HTTPS hop to Veyron cannot work.
    case "$(_jp backendtlspolicy veyron-api '{.status.ancestors[*].conditions[?(@.type=="Accepted")].status}')" in *True*) ;; *) return 1 ;; esac
}
verify_console_gateway() {
    local pem ca
    [ "$(_jp gateway veyron-api '{.spec.listeners[?(@.name=="https")].hostname}')" = "${GATEWAY_HOST}" ] || return 1
    [ "$(_jp gateway veyron-api '{.spec.listeners[?(@.name=="https")].tls.certificateRefs[0].name}')" = "$(gateway_tls_secret)" ] || return 1
    [ "$(_jp httproute veyron-api-console-redirect '{.spec.rules[0].filters[0].requestRedirect.port}')" = "$(gateway_public_port)" ] || return 1
    pem="$(_veyron_cert_pem)"; ca="$(_jp configmap "${GATEWAY_CA_CONFIGMAP}" '{.data.ca\.crt}')"
    [ -n "${pem}" ] && [ "${pem}" = "${ca}" ] || return 1
    _gateway_accepted
}

apply_console_gateway() {
    local d pem class secret
    have openssl || { STEP_HINT="openssl is needed for the gateway certificates."; return 1; }
    _require_backend_tls_crd || return 1
    class="$(setura_class)"
    [ -n "${class}" ] || { STEP_HINT="No Setura GatewayClass was found."; return 1; }
    secret="$(gateway_tls_secret)"

    # 1. The certificate browsers see.
    if [ -n "${GATEWAY_TLS_SECRET}" ]; then
        if ! _secret_exists "${secret}"; then
            STEP_HINT="Secret ${secret} was not found. Create it with: kubectl -n ${NAMESPACE} create secret tls ${secret} --cert=FILE --key=FILE   then run this again."
            return 1
        fi
    elif ! _secret_exists "${secret}" || ! _cert_matches "$(kc -n "${NAMESPACE}" get secret "${secret}" -o jsonpath='{.data.tls\.crt}' | base64 -d 2>/dev/null)" "${GATEWAY_HOST}"; then
        # Our own self-signed one: made once, and remade only when the hostname changes.
        kc -n "${NAMESPACE}" delete secret "${secret}" --ignore-not-found >>"${LOG_FILE}" 2>&1 || return 1
        _create_tls_secret "${secret}" "DNS:${GATEWAY_HOST}" || return 1
    fi

    # 2. What Setura trusts when it connects to Veyron: Veyron's own certificate, which must name the Service.
    pem="$(_veyron_cert_pem)"
    if ! _cert_matches "${pem}" "veyron-api.${NAMESPACE}.svc"; then
        STEP_HINT="Veyron's certificate (Secret veyron-tls) is not valid for veyron-api.${NAMESPACE}.svc, so Setura cannot verify it. Delete the Secret, run this installer again, then restart: kubectl -n ${NAMESPACE} rollout restart deploy/veyron-api"
        return 1
    fi
    d="$(_tmpdir)"
    printf '%s\n' "${pem}" >"${d}/ca.crt"
    if ! kc -n "${NAMESPACE}" create configmap "${GATEWAY_CA_CONFIGMAP}" --from-file=ca.crt="${d}/ca.crt" --dry-run=client -o yaml >"${d}/ca.yaml" 2>>"${LOG_FILE}" \
        || ! run kc apply -f "${d}/ca.yaml"; then rm -rf "${d}"; return 1; fi

    # 3. Gateway, routes and BackendTLSPolicy. deploy/k8s.yaml's Service veyron-api listens on 443.
    STEP_HINT="The gateway objects could not be created. Details: ${LOG_FILE}"
    if ! helm template veyron-api "${REPO_DIR}/charts/veyron" --namespace "${NAMESPACE}" \
            --show-only templates/console-gateway.yaml --set service.port=443 \
            --set console.gateway.enabled=true --set-string "console.gateway.host=${GATEWAY_HOST}" \
            --set-string "console.gateway.gatewayClassName=${class}" --set-string "console.gateway.tlsSecretName=${secret}" \
            --set "console.gateway.publicHttpsPort=$(gateway_public_port)" \
            --set-string "console.gateway.backendTLS.caConfigMapName=${GATEWAY_CA_CONFIGMAP}" \
            >"${d}/gateway.yaml" 2>>"${LOG_FILE}" || ! run kc apply -f "${d}/gateway.yaml"; then rm -rf "${d}"; return 1; fi
    rm -rf "${d}"
    STEP_HINT="Setura did not accept the console route. See why with: kubectl -n ${NAMESPACE} describe gateway,httproute,backendtlspolicy   (an old Setura, or one installed without rights to BackendTLSPolicy, cannot do this)."
    poll 24 _gateway_accepted
}

print_gateway_info() {
    say ""
    say "  Through Setura:  $(gateway_url)"
    if [ "$(kc -n "${SETURA_NS}" get service setura-gateway -o jsonpath='{.spec.type}' 2>/dev/null)" = ClusterIP ]; then
        warn "Setura's Service is ClusterIP, so it is not reachable from outside the cluster until you expose it."
    fi
    say "  Point the DNS name ${GATEWAY_HOST} at this server ($(server_address)) if it does not already."
    [ -n "${GATEWAY_TLS_SECRET}" ] || say "  The certificate is self-signed; your browser will warn once. Use VEYRON_GATEWAY_TLS_SECRET for your own."
}
