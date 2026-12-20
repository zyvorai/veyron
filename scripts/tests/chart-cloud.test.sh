#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Renders charts/veyron for cloud installs: scheduling fields, PodDisruptionBudget, ServiceAccount annotations, Service
# annotations / load balancer fields, the optional Ingress, cluster DNS and node port, and the three cloud example files.
# Needs helm, no cluster. kubeconform is used when installed.   bash scripts/tests/chart-cloud.test.sh
set -uo pipefail

CHART="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/charts/veyron"
command -v helm >/dev/null 2>&1 || { echo "helm not installed — chart tests skipped"; exit 0; }
PASS=0; FAIL=0
t_ok()   { PASS=$((PASS + 1)); printf '  ok   %s\n' "$1"; }
t_fail() { FAIL=$((FAIL + 1)); printf '  FAIL %s\n' "$1"; }
render() { OUT="$(helm template veyron-api "${CHART}" -n veyron-system "$@" 2>&1)"; RC=$?; }
has()    { if printf '%s\n' "${OUT}" | grep -qF -- "$2"; then t_ok "$1"; else t_fail "$1 (missing: $2)"; fi; }
hasnt()  { if printf '%s\n' "${OUT}" | grep -qF -- "$2"; then t_fail "$1 (unexpected: $2)"; else t_ok "$1"; fi; }
kinds()  { printf '%s\n' "${OUT}" | grep -c "^kind: $1\$"; }
envval() { printf '%s\n' "${OUT}" | grep -A1 -- "- name: $1\$" | sed -n 's/^ *value: //p' | head -n 1; }
eq() { if [ "$2" = "$3" ]; then t_ok "$1"; else t_fail "$1 (got '$2', want '$3')"; fi; }

echo "defaults (no regression)"
render
if [ "${RC}" = 0 ]; then t_ok "renders"; else t_fail "render failed: ${OUT}"; fi
eq "no Ingress" "$(kinds Ingress)" "0"
eq "PodDisruptionBudget on" "$(kinds PodDisruptionBudget)" "1"
has "NodePort Service" "type: NodePort"
has "nodePort 30151" "nodePort: 30151"
eq "node port env" "$(envval VEYRON_API_NODE_PORT)" '"30151"'
eq "cluster DNS env omitted by default (the API detects it)" "$(envval VEYRON_CLUSTER_DNS)" ""
hasnt "no nodeSelector" "nodeSelector:"
hasnt "no tolerations" "tolerations:"
hasnt "no externalTrafficPolicy" "externalTrafficPolicy"
eq "component label once on the Deployment" "$(printf '%s\n' "${OUT}" | awk '/^kind: Deployment/{d=1} d&&/^spec:/{exit} d&&/app.kubernetes.io\/component/{n++} END{print n+0}')" "1"

echo "scheduling"
render --set nodeSelector."kubernetes\.io/arch"=amd64 \
  --set 'tolerations[0].key=dedicated' --set 'tolerations[0].operator=Exists' \
  --set 'affinity.nodeAffinity.requiredDuringSchedulingIgnoredDuringExecution.nodeSelectorTerms[0].matchExpressions[0].key=topology.kubernetes.io/zone' \
  --set 'affinity.nodeAffinity.requiredDuringSchedulingIgnoredDuringExecution.nodeSelectorTerms[0].matchExpressions[0].operator=Exists' \
  --set 'topologySpreadConstraints[0].maxSkew=1' --set 'topologySpreadConstraints[0].topologyKey=topology.kubernetes.io/zone' \
  --set 'topologySpreadConstraints[0].whenUnsatisfiable=ScheduleAnyway'
[ "${RC}" = 0 ] || t_fail "render failed: ${OUT}"
has "nodeSelector arch" "kubernetes.io/arch: amd64"
has "toleration" "key: dedicated"
has "affinity" "nodeAffinity:"
has "topology spread" "topologyKey: topology.kubernetes.io/zone"
has "topology spread gets the pod selector" "app.kubernetes.io/instance: veyron-api"

echo "PodDisruptionBudget"
render --set podDisruptionBudget.enabled=false
eq "disabled: none" "$(kinds PodDisruptionBudget)" "0"
render --set podDisruptionBudget.minAvailable=1
has "minAvailable" "minAvailable: 1"

echo "ServiceAccount annotations"
render --set 'serviceAccount.annotations.eks\.amazonaws\.com/role-arn=arn:aws:iam::111122223333:role/veyron'
has "IRSA annotation" "eks.amazonaws.com/role-arn: arn:aws:iam::111122223333:role/veyron"

echo "Service for a cloud load balancer"
render --set service.type=LoadBalancer --set service.externalTrafficPolicy=Local \
  --set 'service.loadBalancerSourceRanges={203.0.113.0/24}' \
  --set 'service.annotations.service\.beta\.kubernetes\.io/aws-load-balancer-scheme=internal'
has "LoadBalancer" "type: LoadBalancer"
has "externalTrafficPolicy" "externalTrafficPolicy: Local"
has "source ranges" "- 203.0.113.0/24"
has "annotation" "service.beta.kubernetes.io/aws-load-balancer-scheme: internal"
hasnt "no fixed nodePort on LoadBalancer" "nodePort: 30151"
render --set service.type=ClusterIP --set 'service.loadBalancerSourceRanges={203.0.113.0/24}'
hasnt "source ranges ignored for ClusterIP" "loadBalancerSourceRanges"

echo "cluster DNS and node port"
render --set api.clusterDns=172.20.0.10 --set service.nodePort=30999
eq "cluster DNS" "$(envval VEYRON_CLUSTER_DNS)" '"172.20.0.10"'
eq "node port follows service.nodePort" "$(envval VEYRON_API_NODE_PORT)" '"30999"'

echo "Ingress"
render --set ingress.enabled=true
if [ "${RC}" != 0 ]; then t_ok "refuses without hosts"; else t_fail "rendered an Ingress without hosts"; fi
render --set ingress.enabled=true --set ingress.className=nginx --set 'ingress.hosts={veyron.example.com}' \
  --set 'ingress.annotations.nginx\.ingress\.kubernetes\.io/backend-protocol=HTTPS' \
  --set 'ingress.tls[0].secretName=veyron-public-tls' --set 'ingress.tls[0].hosts={veyron.example.com}'
[ "${RC}" = 0 ] || t_fail "render failed: ${OUT}"
eq "one Ingress" "$(kinds Ingress)" "1"
has "class" 'ingressClassName: "nginx"'
has "host rule" 'host: "veyron.example.com"'
has "backend service" "name: veyron-api"
has "backend port" "number: 5151"
has "backend protocol annotation" "nginx.ingress.kubernetes.io/backend-protocol: HTTPS"
has "tls secret" "secretName: veyron-public-tls"

echo "trusted proxies (rate limit and audit client IP behind an ingress)"
render
hasnt "unset by default" "VEYRON_TRUSTED_PROXIES"
render --set rateLimit.trustedProxies=10.0.0.0/8
eq "string value" "$(envval VEYRON_TRUSTED_PROXIES)" '"10.0.0.0/8"'
render --set 'rateLimit.trustedProxies={10.0.0.0/8,fd00::/8}'
eq "list value is joined" "$(envval VEYRON_TRUSTED_PROXIES)" '"10.0.0.0/8,fd00::/8"'

echo "cloud examples"
for c in eks gke aks; do
  f="${CHART}/examples/values-${c}.yaml"
  if helm lint "${CHART}" -f "${f}" >/dev/null 2>&1; then t_ok "${c}: helm lint"; else t_fail "${c}: helm lint"; fi
  render -f "${f}"
  if [ "${RC}" != 0 ]; then t_fail "${c}: helm template: ${OUT}"; continue; fi
  t_ok "${c}: helm template"
  hasnt "${c}: no arch nodeSelector (multi-arch image)" "kubernetes.io/arch"
  has "${c}: cloud image tag" "ghcr.io/zyvorai/veyron:0.8.0-cloud"
  has "${c}: Ingress rendered" "kind: Ingress"
  if command -v kubeconform >/dev/null 2>&1; then
    if printf '%s\n' "${OUT}" | kubeconform -strict -ignore-missing-schemas -summary >/dev/null 2>&1; then
      t_ok "${c}: kubeconform"
    else
      t_fail "${c}: kubeconform"
    fi
  fi
done

echo "per-cluster relay settings"
render
hasnt "no relay file by default" "VEYRON_KAIRON_RELAY_CLUSTERS_FILE"
hasnt "no relay ConfigMap by default" "relay-clusters"
hasnt "no relay mounts by default" "relay-secrets"
render --set kaironRelay.secretName=veyron-relay \
  --set 'kaironRelay.clusters.prod-eks.urlTemplate=https://{node_ip}:8090' \
  --set 'kaironRelay.clusters.prod-eks.tokenSecretKey=prod-eks.token' \
  --set 'kaironRelay.clusters.prod-eks.caSecretKey=prod-eks.ca.pem' \
  --set 'kaironRelay.clusters.lab.tlsInsecure=true'
[ "${RC}" = 0 ] || t_fail "render failed: ${OUT}"
eq "relay file env" "$(envval VEYRON_KAIRON_RELAY_CLUSTERS_FILE)" "/etc/veyron/relay-clusters/clusters.json"
has "ConfigMap name" "name: veyron-api-relay-clusters"
has "token is a mounted file path" '"tokenFile": "/etc/veyron/relay-secrets/prod-eks.token"'
has "ca is a mounted file path" '"caBundleFile": "/etc/veyron/relay-secrets/prod-eks.ca.pem"'
has "url template" '"urlTemplate": "https://{node_ip}:8090"'
has "tlsInsecure kept" '"tlsInsecure": true'
has "secret volume" "secretName: veyron-relay"
render --set 'kaironRelay.clusters.x.tokenSecretKey=t'
if [ "${RC}" != 0 ]; then t_ok "tokenSecretKey without secretName fails"; else t_fail "tokenSecretKey without secretName rendered"; fi

printf '\n%d passed, %d failed\n' "${PASS}" "${FAIL}"
[ "${FAIL}" = 0 ]
