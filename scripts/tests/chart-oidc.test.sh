#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Renders charts/veyron and checks the SSO redirect env: the code reads VEYRON_OIDC_REDIRECT_URIS (plural).
# Needs helm, no cluster.   bash scripts/tests/chart-oidc.test.sh
set -uo pipefail

CHART="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/charts/veyron"
command -v helm >/dev/null 2>&1 || { echo "helm not installed — chart tests skipped"; exit 0; }
PASS=0; FAIL=0
t_ok()   { PASS=$((PASS + 1)); printf '  ok   %s\n' "$1"; }
t_fail() { FAIL=$((FAIL + 1)); printf '  FAIL %s\n' "$1"; }
render() { OUT="$(helm template veyron-api "${CHART}" -n veyron-system "$@" 2>&1)"; RC=$?; [ "${RC}" = 0 ] || t_fail "render failed: ${OUT}"; }
# value of env var $1 in the rendered output, empty when absent
envval() { printf '%s\n' "${OUT}" | grep -A1 -- "- name: $1\$" | sed -n 's/^ *value: //p' | head -n 1; }
eq() { if [ "$2" = "$3" ]; then t_ok "$1"; else t_fail "$1 (got '$2', want '$3')"; fi; }
base=(--set oidc.issuer=https://idp.example.com --set oidc.clientId=veyron)

echo "unset"
render "${base[@]}"
eq "no plural env" "$(envval VEYRON_OIDC_REDIRECT_URIS)" ""
eq "no singular env" "$(envval VEYRON_OIDC_REDIRECT_URI)" ""

echo "legacy single value"
render "${base[@]}" --set oidc.redirectUri=https://a.example.com/cb
eq "plural emitted from singular value" "$(envval VEYRON_OIDC_REDIRECT_URIS)" '"https://a.example.com/cb"'
eq "singular still emitted" "$(envval VEYRON_OIDC_REDIRECT_URI)" '"https://a.example.com/cb"'

echo "list"
render "${base[@]}" --set 'oidc.redirectUris={https://a.example.com/cb,https://b.example.com/cb}'
eq "list is comma-joined" "$(envval VEYRON_OIDC_REDIRECT_URIS)" '"https://a.example.com/cb,https://b.example.com/cb"'
eq "no singular env" "$(envval VEYRON_OIDC_REDIRECT_URI)" ""

echo "both set: the list wins"
render "${base[@]}" --set oidc.redirectUri=https://old.example.com/cb --set 'oidc.redirectUris={https://a.example.com/cb}'
eq "plural from list" "$(envval VEYRON_OIDC_REDIRECT_URIS)" '"https://a.example.com/cb"'

printf '\n%d passed, %d failed\n' "${PASS}" "${FAIL}"
[ "${FAIL}" = 0 ]
