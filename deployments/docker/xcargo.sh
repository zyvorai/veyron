#!/bin/sh
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Dockerfile helper: run cargo for the musl target of the image being built (TARGETARCH), static, cross-compiling with
# the Debian gnu cross gcc when the build host is another architecture.
#   xcargo.sh triple            print the Rust target triple
#   xcargo.sh <cargo args...>   cargo <args> --target <triple> with static CRT
set -eu

arch="${TARGETARCH:-}"
if [ -z "$arch" ]; then   # legacy builder without BuildKit platform ARGs: build for the host
  case "$(uname -m)" in x86_64) arch=amd64 ;; aarch64 | arm64) arch=arm64 ;; *) arch="$(uname -m)" ;; esac
fi
case "$arch" in
  amd64) triple=x86_64-unknown-linux-musl; gnu=x86_64-linux-gnu; host_is_target=$([ "$(uname -m)" = x86_64 ] && echo 1 || echo 0) ;;
  arm64) triple=aarch64-unknown-linux-musl; gnu=aarch64-linux-gnu; host_is_target=$([ "$(uname -m)" = aarch64 ] && echo 1 || echo 0) ;;
  *) echo "xcargo: unsupported TARGETARCH '$arch' (amd64 and arm64 only)" >&2; exit 1 ;;
esac

if [ "${1:-}" = triple ]; then echo "$triple"; exit 0; fi

if [ "$host_is_target" = 0 ]; then
  upper="$(echo "$triple" | tr 'a-z-' 'A-Z_')"
  lower="$(echo "$triple" | tr '-' '_')"
  export "CC_${lower}=${gnu}-gcc" "CARGO_TARGET_${upper}_LINKER=${gnu}-gcc"
fi
export RUSTFLAGS="-C target-feature=+crt-static"
exec cargo "$@" --target "$triple"
