#!/usr/bin/env bash
# Verify Kubernetes cluster prerequisites for Veyron / v9s client bundles.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"
export PKG_INSTALL_ROOT="${ROOT}"
# shellcheck source=/dev/null
[[ -f "${ROOT}/.package-lib/package-ui.sh" ]] && source "${ROOT}/.package-lib/package-ui.sh"

[[ "${1:-}" == "-h" || "${1:-}" == "--help" ]] && {
  pkg_script_help "test-cluster.sh"
  exit 0
}
# shellcheck source=/dev/null
[[ -f "${ROOT}/cluster/env.sh" ]] && source "${ROOT}/cluster/env.sh"

PRODUCT="${PRODUCT:-Kubernetes client}"
APP_PORT="${APP_PORT:-5151}"
ENV_PREFIX="${ENV_PREFIX:-VEYRON}"
KUBECONFIG="${KUBECONFIG:-${HOME}/.kube/config}"

_PKG_SESSION_START=${SECONDS}
pkg_counters_reset
pkg_banner "${PRODUCT} cluster test" "KUBECONFIG=${KUBECONFIG}"

if ! command -v kubectl >/dev/null 2>&1; then
  pkg_fail "kubectl not in PATH — run ./install-client-deps.sh"
  pkg_summary "Cluster test"
  exit 1
fi
export KUBECONFIG
if ! kubectl cluster-info >/dev/null 2>&1; then
  pkg_fail "Cannot reach API server — check KUBECONFIG and network"
  pkg_summary "Cluster test"
  exit 1
fi
pkg_ok "kubectl → API server"

if kubectl get crd machines.kairon.zyvor.dev >/dev/null 2>&1; then
  pkg_ok "Kairon Machine CRD"
else
  pkg_fail "Kairon missing (machines.kairon.zyvor.dev CRD) — install Kairon first"
fi

ready=$(kubectl -n kairon-system get deploy kairon-controller -o jsonpath='{.status.readyReplicas}' 2>/dev/null || true)
if [[ "${ready:-0}" -ge 1 ]]; then
  pkg_ok "kairon-controller ready"
else
  pkg_warn "kairon-controller not ready — kubectl -n kairon-system get deploy kairon-controller"
fi

want=$(kubectl -n kairon-system get ds kairon-node -o jsonpath='{.status.desiredNumberScheduled}' 2>/dev/null || true)
have=$(kubectl -n kairon-system get ds kairon-node -o jsonpath='{.status.numberReady}' 2>/dev/null || true)
if [[ "${want:-0}" -ge 1 && "${have:-0}" -ge "${want:-0}" ]]; then
  pkg_ok "kairon-node DaemonSet ready (${have}/${want})"
else
  pkg_warn "kairon-node DaemonSet not ready (${have:-0}/${want:-0})"
fi

if kubectl get crd ciliumnetworkpolicies.cilium.io >/dev/null 2>&1; then
  pkg_ok "Cilium CRDs"
else
  pkg_skip "Cilium not detected (non-Cilium CNI)"
fi

if kubectl get deployment metrics-server -n kube-system >/dev/null 2>&1; then
  pkg_ok "metrics-server"
else
  pkg_skip "metrics-server (optional)"
fi

if [[ -n "${APP_NAMESPACE:-}" ]] && kubectl get namespace "${APP_NAMESPACE}" >/dev/null 2>&1; then
  pkg_ok "namespace ${APP_NAMESPACE}"
else
  pkg_skip "namespace ${APP_NAMESPACE:-<unset>} — create when deploying in-cluster"
fi

pkg_summary "Cluster readiness"
[[ "${_PKG_COUNTERS_FAIL}" -eq 0 ]]
