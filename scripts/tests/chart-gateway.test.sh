#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Renders charts/veyron with console.gateway off and on (docs/setura.md). Needs helm, no cluster.
#   bash scripts/tests/chart-gateway.test.sh
set -uo pipefail

CHART="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/charts/veyron"
command -v helm >/dev/null 2>&1 || { echo "helm not installed — chart tests skipped"; exit 0; }
PASS=0; FAIL=0
t_ok()   { PASS=$((PASS + 1)); printf '  ok   %s\n' "$1"; }
t_fail() { FAIL=$((FAIL + 1)); printf '  FAIL %s\n' "$1"; [ -n "${2:-}" ] && printf '%s\n' "$2" | head -n 30 | sed 's/^/       | /'; }
has()    { if printf '%s' "$2" | grep -qF -- "$3"; then t_ok "$1"; else t_fail "$1 (missing: $3)" "$2"; fi; }
hasnt()  { if printf '%s' "$2" | grep -qF -- "$3"; then t_fail "$1 (found: $3)"; else t_ok "$1"; fi; }
render() { OUT="$(helm template veyron-api "${CHART}" -n veyron-system "$@" 2>&1)"; RC=$?; }
# one document of ${OUT} by kind and name
doc() { printf '%s\n' "${OUT}" | awk -v k="kind: $1" -v n="  name: $2" 'BEGIN{RS="\n---\n"} { split($0,l,"\n"); K=0; N=0; for (i in l) { if (l[i]==k) K=1; if (l[i]==n) N=1 } if (K && N) print }'; }
on=(--set console.gateway.enabled=true --set console.gateway.host=veyron.example.com)

echo "off (default)"
render
for kind in 'kind: Gateway' 'kind: HTTPRoute' 'kind: BackendTLSPolicy' 'name: veyron-api-ca' 'gateway.networking.k8s.io'; do
    hasnt "no ${kind}" "${OUT}" "${kind}"
done
has "NodePort service unchanged" "$(doc Service veyron-api)" "nodePort: 30151"
render --set console=null
if [ "${RC}" = 0 ]; then t_ok "values from before this feature still render"; else t_fail "console=null fails" "${OUT}"; fi

echo "on"
render "${on[@]}" --set console.gateway.tlsSecretName=web
if [ "${RC}" = 0 ]; then t_ok "renders"; else t_fail "render failed" "${OUT}"; fi
gw="$(doc Gateway veyron-api)"
has "class setura" "${gw}" 'gatewayClassName: "setura"'
has "HTTPS listener" "${gw}" "protocol: HTTPS"
has "listener on 443" "${gw}" "port: 443"
route="$(doc HTTPRoute veyron-api-console)"
has "route on the https listener" "${route}" "sectionName: https"
has "route to the API service port" "${route}" "port: 5151"
hasnt "no timeouts (they would cut consoles)" "${route}" "timeouts"
has "HTTP redirects to HTTPS" "$(doc HTTPRoute veyron-api-console-redirect)" "scheme: https"
pol="$(doc BackendTLSPolicy veyron-api)"
has "policy verifies the service name" "${pol}" 'hostname: "veyron-api.veyron-system.svc"'
has "policy trusts the CA ConfigMap" "${pol}" 'name: "veyron-api-ca"'
secret_crt="$(doc Secret veyron-api-tls | sed -n 's/^  tls\.crt: "\(.*\)"$/\1/p' | base64 -d)"
ca_line="$(doc ConfigMap veyron-api-ca | sed -n 's/^  ca\.crt: "\(.*\)"$/\1/p')"
if [ -n "${secret_crt}" ] && [ "$(printf '%b' "${ca_line}")" = "${secret_crt}" ]; then t_ok "CA ConfigMap is the certificate in the Secret"
else t_fail "CA ConfigMap differs from the TLS Secret"; fi
hasnt "console routing adds no expose settings" "${OUT}" "VEYRON_GATEWAY_ENABLED"

echo "options"
render "${on[@]}" --set console.gateway.tlsSecretName=web --set console.gateway.publicHttpsPort=30443 --set console.gateway.httpsPort=7443
has "listener port override" "$(doc Gateway veyron-api)" "port: 7443"
has "redirect to the public port" "$(doc HTTPRoute veyron-api-console-redirect)" "port: 30443"
render "${on[@]}" --set console.gateway.createGateway=false --set console.gateway.gatewayName=shared --set console.gateway.gatewayNamespace=edge
hasnt "existing Gateway: none created" "${OUT}" "kind: Gateway"
has "existing Gateway: parent namespace" "$(doc HTTPRoute veyron-api-console)" 'namespace: "edge"'
hasnt "existing Gateway: no redirect route" "${OUT}" "console-redirect"
render "${on[@]}" --set console.gateway.tlsSecretName=web --set console.gateway.backendTLS.caConfigMapName=my-ca
has "own CA ConfigMap referenced" "$(doc BackendTLSPolicy veyron-api)" 'name: "my-ca"'
hasnt "own CA ConfigMap not overwritten" "${OUT}" "name: veyron-api-ca"
render "${on[@]}" --set console.gateway.tlsSecretName=web --set tls.enabled=false
hasnt "API without TLS: no BackendTLSPolicy" "${OUT}" "BackendTLSPolicy"
render "${on[@]}" --set console.gateway.allowPlaintext=true
has "plaintext opt-in: route on http" "$(doc HTTPRoute veyron-api-console)" "sectionName: http"
hasnt "plaintext opt-in: no HTTPS listener" "$(doc Gateway veyron-api)" "protocol: HTTPS"

echo "refusals"
refuse() { local name="$1" want="$2"; shift 2; render "$@"; if [ "${RC}" != 0 ]; then has "${name}" "${OUT}" "${want}"; else t_fail "${name}: rendered"; fi; }
refuse "no host" "console.gateway.host is required" --set console.gateway.enabled=true
refuse "IP as host" "must be a DNS name" --set console.gateway.enabled=true --set console.gateway.host=10.0.0.1
refuse "no TLS secret" "tlsSecretName is required" "${on[@]}"
refuse "existing Gateway without a name" "gatewayName is required" "${on[@]}" --set console.gateway.createGateway=false
refuse "own TLS Secret that cannot be read" "caConfigMapName" "${on[@]}" --set console.gateway.tlsSecretName=web --set tls.existingSecret=mine

echo
echo "passed: ${PASS}  failed: ${FAIL}"
[ "${FAIL}" = 0 ]
