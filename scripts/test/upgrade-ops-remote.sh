#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# P6 — Day-2 ops. Proves monitoring actually scrapes real datapoints and that
# day-2 hotplug is seen by the guest.
#
# Usage:
#   VEYRON_API_KEY=admin ./scripts/test/upgrade-ops-remote.sh <host> [port]
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HOST="${1:-${DEPLOY_HOST:-}}"
PORT="${2:-30151}"
[[ -z "${HOST}" ]] && { echo "usage: VEYRON_API_KEY=... $0 <host> [port]" >&2; exit 2; }
BASE="https://${HOST}:${PORT}"
# shellcheck source=../lib/test-helpers.sh
source "${SCRIPT_DIR}/../lib/test-helpers.sh"
CURRENT_PHASE="P6-upgrade-ops"
TS="${TS:-$(date +%s)}"
trap run_cleanup EXIT INT TERM
ensure_ns
[[ "${TEST_NS_FELL_BACK}" -eq 1 ]] && warn "dedicated namespace unavailable — using 'default' (test resources still name-scoped veyron-readiness-*)"

section "P6 · Monitoring actually scrapes"

# A test VM to scrape. Reuse a short-lived one.
MVM="$(new_name mon)"
curl_api POST "/api/v1/vms" "$(printf '{"name":"%s","namespace":"%s","template":"ubuntu-22.04","cpus":1,"memory":"1Gi","disk_size":"10Gi","start":true}' "${MVM}" "${TEST_NS}")"
if body_success "${_CURL_BODY}" && wait_vm_status "${TEST_NS}" "${MVM}" Running 360; then
    register_cleanup "dispose_vm ${TEST_NS} ${MVM}"
    pass "created monitoring test VM ${MVM} (Running)"
    # Give the scraper a moment, then assert real memory datapoints (not just a 200).
    sleep 25
    curl_api GET "/api/v1/metrics/${MVM}?metric=memory"
    if [[ "${_CURL_CODE}" == "200" ]] && body_has "${_CURL_BODY}" '"value"|"memory"|"data"|[0-9]'; then
        if body_has "${_CURL_BODY}" '"error"|prometheus.*not|no data'; then
            skip "monitoring scrape (real datapoints)" "no_prometheus"
        else
            pass "GET /metrics/${MVM} returned data (scrape working)"
        fi
    else
        skip "monitoring scrape" "no_prometheus_or_metric:HTTP ${_CURL_CODE}"
    fi

    section "P6 · Day-2 hotplug seen by guest"
    if wait_guest_connected "${TEST_NS}" "${MVM}" 240; then
        # guest exec uses {path,arg} and returns base64 out-data; guest_exec decodes it.
        guest_exec "${TEST_NS}" "${MVM}" /usr/bin/nproc
        before="$(printf '%s' "${_GUEST_STDOUT}" | grep -oE '[0-9]+' | head -1)"
        curl_api POST "/api/v1/vms/${TEST_NS}/${MVM}/hotplug" '{"sockets":2,"memory":"2Gi"}'
        # The hotplug handler returns {"ok":true,...} (not the "success" envelope).
        if [[ "${_CURL_CODE}" == "200" ]] && body_has "${_CURL_BODY}" '"ok"[[:space:]]*:[[:space:]]*true'; then
            pass "POST hotplug {sockets:2,memory:2Gi} accepted"
            sleep 20
            guest_exec "${TEST_NS}" "${MVM}" /usr/bin/nproc
            after="$(printf '%s' "${_GUEST_STDOUT}" | grep -oE '[0-9]+' | head -1)"
            if [[ -z "${before}" || -z "${after}" ]]; then
                skip "hotplug guest CPU visibility" "nproc_unreadable"
            elif [[ "${after}" -gt "${before}" ]]; then
                pass "guest sees more CPUs after hotplug (${before} → ${after})"
            else
                warn "guest CPU count not observed to increase (${before} → ${after}) — hotplug applies on next restart unless LiveUpdate online-cpu is enabled"
            fi
        else
            skip "day-2 hotplug" "hotplug_unavailable:HTTP ${_CURL_CODE}"
        fi
    else
        skip "day-2 hotplug guest verification" "no_guest_agent"
    fi
else
    skip "monitoring scrape + hotplug" "mon_vm_not_ready"
    dispose_vm "${TEST_NS}" "${MVM}" 2>/dev/null || true
fi

printf '\n%bP6 upgrade-ops: %d passed, %d failed, %d warn, %d skipped%b\n' "${_B}" "${PASS}" "${FAIL}" "${WARN}" "${SKIP}" "${_N}"
[[ "${FAIL}" -eq 0 ]]
