#!/usr/bin/env bash
# Copyright 2027 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Renders charts/veyron and checks kubeconfig.existingSecret (read-only mount + KUBECONFIG), extraCABundle (init container that
# joins the system roots with yours, SSL_CERT_FILE), image.variant (-cloud tag) and the empty api.clusterDns default.
# Needs helm, no cluster. kubeconform is used when installed.   bash scripts/tests/chart-kubeconfig.test.sh
set -uo pipefail

CHART="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/charts/veyron"
command -v helm >/dev/null 2>&1 || { echo "helm not installed — chart tests skipped"; exit 0; }
PASS=0; FAIL=0
t_ok()   { PASS=$((PASS + 1)); printf '  ok   %s\n' "$1"; }
t_fail() { FAIL=$((FAIL + 1)); printf '  FAIL %s\n' "$1"; }
render() { OUT="$(helm template veyron-api "${CHART}" -n veyron-system "$@" 2>&1)"; RC=$?; }
has()    { if printf '%s\n' "${OUT}" | grep -qF -- "$2"; then t_ok "$1"; else t_fail "$1 (missing: $2)"; fi; }
hasnt()  { if printf '%s\n' "${OUT}" | grep -qF -- "$2"; then t_fail "$1 (unexpected: $2)"; else t_ok "$1"; fi; }
envval() { printf '%s\n' "${OUT}" | grep -A1 -- "- name: $1\$" | sed -n 's/^ *value: //p' | head -n 1; }
eq() { if [ "$2" = "$3" ]; then t_ok "$1"; else t_fail "$1 (got '$2', want '$3')"; fi; }
count() { printf '%s\n' "${OUT}" | grep -cF -- "$1"; }
kc() { if command -v kubeconform >/dev/null 2>&1; then
  if printf '%s\n' "${OUT}" | kubeconform -strict -ignore-missing-schemas -summary >/dev/null 2>&1; then t_ok "$1: kubeconform"; else t_fail "$1: kubeconform"; fi
fi; }

echo "defaults (no regression)"
render
if [ "${RC}" = 0 ]; then t_ok "renders"; else t_fail "render failed: ${OUT}"; fi
eq "no KUBECONFIG" "$(envval KUBECONFIG)" ""
eq "no SSL_CERT_FILE" "$(envval SSL_CERT_FILE)" ""
eq "no VEYRON_CLUSTER_DNS (the API detects it)" "$(envval VEYRON_CLUSTER_DNS)" ""
hasnt "no init container" "initContainers:"
hasnt "no kubeconfig volume" "name: kubeconfig"
hasnt "no /tmp mount" "mountPath: /tmp"
has "default image tag is the chart appVersion" "image: \"ghcr.io/zyvorai/veyron:$(sed -n 's/^appVersion: "\(.*\)"/\1/p' "$(dirname "${BASH_SOURCE[0]}")/../../charts/veyron/Chart.yaml")\""
kc defaults

echo "cluster DNS"
render --set api.clusterDns=172.20.0.10
eq "explicit cluster DNS is unchanged" "$(envval VEYRON_CLUSTER_DNS)" '"172.20.0.10"'
render --set api.clusterDns=10.43.0.10
eq "k3s value still honoured" "$(envval VEYRON_CLUSTER_DNS)" '"10.43.0.10"'

echo "image variant"
render --set image.variant=cloud --set image.tag=0.7.2
has "cloud tag" 'image: "ghcr.io/zyvorai/veyron:0.7.2-cloud"'
hasnt "plain tag gone" 'veyron:0.7.2"'
render --set image.variant=cloud --set image.tag=0.7.2-cloud
has "a -cloud tag is not suffixed twice" 'image: "ghcr.io/zyvorai/veyron:0.7.2-cloud"'
APP_VERSION="$(sed -n 's/^appVersion: "\(.*\)"/\1/p' "$(dirname "${BASH_SOURCE[0]}")/../../charts/veyron/Chart.yaml")"
render --set image.variant=cloud
has "default tag becomes <appVersion>-cloud" "veyron:${APP_VERSION}-cloud\""
render --set image.variant=full
if [ "${RC}" != 0 ]; then t_ok "unknown variant refused"; else t_fail "unknown variant rendered"; fi
render --set image.tag=0.7.2-cloud
has "tag suffix alone selects the cloud image" 'image: "ghcr.io/zyvorai/veyron:0.7.2-cloud"'

echo "kubeconfig.existingSecret"
render --set kubeconfig.existingSecret=veyron-kubeconfig
if [ "${RC}" = 0 ]; then t_ok "renders"; else t_fail "render failed: ${OUT}"; fi
eq "KUBECONFIG path" "$(envval KUBECONFIG)" '"/etc/veyron/kubeconfig/config"'
eq "HOME for plugin caches" "$(envval HOME)" "/tmp"
has "secret volume" "secretName: veyron-kubeconfig"
has "mounted at the fixed path" "mountPath: /etc/veyron/kubeconfig"
has "tmp emptyDir" "emptyDir: {}"
if printf '%s\n' "${OUT}" | grep -A3 -- "name: kubeconfig" | grep -q "readOnly: true"; then t_ok "mounted read-only"; else t_fail "mounted read-only"; fi
has "readOnlyRootFilesystem kept" "readOnlyRootFilesystem: true"
kc kubeconfig
render --set kubeconfig.existingSecret=kc --set kubeconfig.key=kubeconfig.yaml
eq "custom key" "$(envval KUBECONFIG)" '"/etc/veyron/kubeconfig/kubeconfig.yaml"'
render --set kubeconfig.existingSecret=kc --set tls.enabled=false
has "fsGroup so the pod can read the 0440 Secret without TLS" "fsGroup: 10001"

echo "extraCABundle (ConfigMap)"
render --set extraCABundle.existingConfigMap=corp-ca
if [ "${RC}" = 0 ]; then t_ok "renders"; else t_fail "render failed: ${OUT}"; fi
eq "SSL_CERT_FILE" "$(envval SSL_CERT_FILE)" "/etc/veyron/ca-bundle/ca-bundle.crt"
has "init container" "- name: ca-bundle"
has "joins system roots with yours" "cat /etc/ssl/certs/ca-certificates.crt \"/etc/veyron/extra-ca/\$CA_KEY\" > \"/etc/veyron/ca-bundle/ca-bundle.crt\""
eq "default key" "$(printf '%s\n' "${OUT}" | grep -A1 -- '- name: CA_KEY$' | sed -n 's/^ *value: //p')" '"ca.crt"'
has "ConfigMap volume" "name: corp-ca"
hasnt "no Secret for the CA" "secretName: corp-ca"
eq "init container image equals the app image" "$(count "image: \"ghcr.io/zyvorai/veyron:${APP_VERSION}\"")" "2"
eq "no KUBECONFIG without kubeconfig.existingSecret" "$(envval KUBECONFIG)" ""
kc extraca
echo "extraCABundle (Secret, custom key, cloud image)"
render --set extraCABundle.existingSecret=corp-ca-secret --set extraCABundle.key=bundle.pem --set image.variant=cloud --set image.tag=0.7.2
has "Secret volume" "secretName: corp-ca-secret"
eq "custom key" "$(printf '%s\n' "${OUT}" | grep -A1 -- '- name: CA_KEY$' | sed -n 's/^ *value: //p')" '"bundle.pem"'
eq "init container follows the variant" "$(count 'image: "ghcr.io/zyvorai/veyron:0.7.2-cloud"')" "2"
render --set extraCABundle.existingSecret=a --set extraCABundle.existingConfigMap=b
if [ "${RC}" != 0 ]; then t_ok "both ConfigMap and Secret refused"; else t_fail "both rendered"; fi

echo "both together"
render --set kubeconfig.existingSecret=kc --set extraCABundle.existingConfigMap=corp-ca --set image.variant=cloud
if [ "${RC}" = 0 ]; then t_ok "renders"; else t_fail "render failed: ${OUT}"; fi
kc both

printf '\n%d passed, %d failed\n' "${PASS}" "${FAIL}"
[ "${FAIL}" = 0 ]
