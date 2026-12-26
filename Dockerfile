# syntax=docker/dockerfile:1.4
# Multi-stage build for minimal production image. Builds for linux/amd64 and linux/arm64 (docker buildx --platform): the
# Rust stage runs on the BUILD machine and cross-compiles to a static musl binary (no QEMU for the compile), only the small
# runtime stage is emulated. Targets: the default (last stage) is the plain image; `--target cloud` adds the cloud
# kubeconfig exec plugins (published as the <version>-cloud tag).
# Run scripts/prepare-guestkit-docker.sh before docker build (copies ../guestkit -> ./guestkit).

# React console (frontend/) — Vite build embedded via include_dir! into the Rust binary.
FROM docker.io/library/node:24-slim AS frontend-builder
WORKDIR /frontend
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

FROM --platform=$BUILDPLATFORM docker.io/library/rust:1.100-slim-bookworm AS builder

# Set by BuildKit: the architecture of the image being built and of the machine building it.
ARG TARGETARCH
ARG BUILDARCH

# Additive cargo features on top of the default set (e.g. "trial" for the time-limited
# client tarball — see package-binary-remote.sh --trial). Empty for every normal build,
# including in-cluster deploy-remote.sh/deploy-all-remote.sh images.
ARG VEYRON_EXTRA_FEATURES=""

COPY deployments/docker/xcargo.sh /usr/local/bin/xcargo
# musl-tools for the native build; the gnu cross gcc only when the target architecture differs from the build machine
# (it compiles the C parts, aws-lc and zstd, and links; the Rust runtime and libc are the musl ones).
RUN set -eu; cross=""; \
    if [ "${TARGETARCH:-$BUILDARCH}" != "$BUILDARCH" ]; then \
      case "$TARGETARCH" in arm64) cross="gcc-aarch64-linux-gnu libc6-dev-arm64-cross" ;; amd64) cross="gcc-x86-64-linux-gnu libc6-dev-amd64-cross" ;; esac; \
    fi; \
    apt-get update && apt-get install -y --no-install-recommends musl-tools curl $cross && rm -rf /var/lib/apt/lists/* \
    && rustup target add "$(xcargo triple)"


WORKDIR /build
RUN mkdir -p /out

# GuestKit in-guest agent binary
COPY guestkit/ ./guestkit/
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/build/guestkit/target,sharing=locked \
    cd guestkit \
    && xcargo build --release --features agent --no-default-features \
    && install -Dm755 "target/$(xcargo triple)/release/guestkit" /out/guestkit

# Cache Veyron dependency compilation
COPY Cargo.toml Cargo.lock ./
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/build/target,sharing=locked \
    mkdir src && echo "fn main() {}" > src/main.rs && echo "" > src/lib.rs \
    && { xcargo build --release --bin veyron ${VEYRON_EXTRA_FEATURES:+--features "$VEYRON_EXTRA_FEATURES"} \
       || echo "warning: dependency pre-build failed; the full build below will compile dependencies"; } \
    && t="$(xcargo triple)" \
    && rm -rf src "target/$t/release/veyron" target/"$t"/release/deps/veyron-*

COPY src/ src/
COPY --from=frontend-builder /frontend/dist ./frontend/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/build/target,sharing=locked \
    touch src/main.rs src/lib.rs \
    && xcargo build --release --bin veyron ${VEYRON_EXTRA_FEATURES:+--features "$VEYRON_EXTRA_FEATURES"} \
    && install -Dm755 "target/$(xcargo triple)/release/veyron" /out/veyron

# Runtime image — alpine for minimal size with debugging capability
FROM docker.io/library/alpine:3.24 AS runtime

# git: the content library syncs templates and blueprints from a git repository by running the git binary in a subprocess.
# Needs git 2.37 or newer (alpine 3.20 ships 2.45) and the https remote helper; the build fails if either is missing.
RUN apk add --no-cache ca-certificates git \
    && git --version \
    && test -x "$(git --exec-path)/git-remote-https"
COPY --from=builder /out/veyron /usr/local/bin/veyron
RUN ln -sf /usr/local/bin/veyron /usr/local/bin/vmrogue
COPY --from=builder /out/guestkit /usr/local/bin/guestkit

USER 10001

ENTRYPOINT ["veyron"]
CMD ["api-serve", "--port", "5151", "--host", "0.0.0.0"]

# ---- cloud variant: kubeconfig exec plugins -------------------------------------------------------------------------------
# Downloaded on the build machine (no emulation), one pinned version per tool, every download checked against a SHA256 that was
# taken from the vendor's own checksum file or manifest and verified again by hand (see docs/cloud-deployment.md). All three are
# static Go binaries, so they run on Alpine. To bump a tool: change its version and both checksums together.
#   aws-iam-authenticator  github.com/kubernetes-sigs/aws-iam-authenticator  authenticator_<ver>_checksums.txt
#   kubelogin              github.com/Azure/kubelogin                          kubelogin-linux-<arch>.zip.sha256
#   gke-gcloud-auth-plugin dl.google.com/dl/cloudsdk/channels/rapid            components-2.json (component checksum)
# The AWS CLI v2 is not included: its Linux build needs glibc and Alpine is musl. `aws eks get-token` kubeconfigs need the
# aws-iam-authenticator form instead (docs/cloud-deployment.md).
FROM --platform=$BUILDPLATFORM docker.io/library/alpine:3.24 AS cloud-tools
ARG TARGETARCH
ARG AWS_IAM_AUTHENTICATOR_VERSION=0.7.25
ARG AWS_IAM_AUTHENTICATOR_SHA256_AMD64=c9fea917388c9d629425220269a638ece73ce28fa7293f535f70e80912b21972
ARG AWS_IAM_AUTHENTICATOR_SHA256_ARM64=2886c76b071a725ca5e67e4dddf407c41117209a97edcbfc95ee5a903cdb4f5a
ARG KUBELOGIN_VERSION=0.2.23
ARG KUBELOGIN_SHA256_AMD64=d4c6f4f6aef1bbbc187c4ce818946e8b2f0624cdf58b80f7e0beaceeb51c6c9e
ARG KUBELOGIN_SHA256_ARM64=b3c0bcf4b6aa87a6347dafb95049c8a28ca133ff0d2dbb384439511dbc151319
ARG GKE_AUTH_PLUGIN_VERSION=0.5.22
ARG GKE_AUTH_PLUGIN_BUILD=20261204081843
# Google names 64-bit Arm "arm" and amd64 "x86_64".
ARG GKE_AUTH_PLUGIN_SHA256_AMD64=2489779e03656aaf4b850913651e31c5cf003e048a3723456b50193c65475cf5
ARG GKE_AUTH_PLUGIN_SHA256_ARM64=e138f7ae33eb4b7ada811034b37dde90aea0c670d4e378ce12d999901affabc0
RUN apk add --no-cache ca-certificates curl unzip
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) a=amd64; g=x86_64; iam_sha="$AWS_IAM_AUTHENTICATOR_SHA256_AMD64"; kl_sha="$KUBELOGIN_SHA256_AMD64"; gke_sha="$GKE_AUTH_PLUGIN_SHA256_AMD64" ;; \
      arm64) a=arm64; g=arm; iam_sha="$AWS_IAM_AUTHENTICATOR_SHA256_ARM64"; kl_sha="$KUBELOGIN_SHA256_ARM64"; gke_sha="$GKE_AUTH_PLUGIN_SHA256_ARM64" ;; \
      *) echo "unsupported TARGETARCH '$TARGETARCH'" >&2; exit 1 ;; \
    esac; \
    mkdir -p /out /dl; cd /dl; \
    curl -fsSL --retry 3 -o iam "https://github.com/kubernetes-sigs/aws-iam-authenticator/releases/download/v${AWS_IAM_AUTHENTICATOR_VERSION}/aws-iam-authenticator_${AWS_IAM_AUTHENTICATOR_VERSION}_linux_${a}"; \
    echo "${iam_sha}  iam" | sha256sum -c -; \
    install -m0755 iam /out/aws-iam-authenticator; \
    curl -fsSL --retry 3 -o kl.zip "https://github.com/Azure/kubelogin/releases/download/v${KUBELOGIN_VERSION}/kubelogin-linux-${a}.zip"; \
    echo "${kl_sha}  kl.zip" | sha256sum -c -; \
    unzip -q kl.zip "bin/linux_${a}/kubelogin"; \
    install -m0755 "bin/linux_${a}/kubelogin" /out/kubelogin; \
    curl -fsSL --retry 3 -o gke.tgz "https://dl.google.com/dl/cloudsdk/channels/rapid/components/google-cloud-sdk-gke-gcloud-auth-plugin-linux-${g}-${GKE_AUTH_PLUGIN_BUILD}.tar.gz"; \
    echo "${gke_sha}  gke.tgz" | sha256sum -c -; \
    tar -xzf gke.tgz bin/gke-gcloud-auth-plugin; \
    install -m0755 bin/gke-gcloud-auth-plugin /out/gke-gcloud-auth-plugin

FROM runtime AS cloud
COPY --from=cloud-tools /out/ /usr/local/bin/
# Smoke test at build time (also runs under QEMU for the arm64 image): each plugin starts on this architecture.
RUN aws-iam-authenticator version && kubelogin --version && gke-gcloud-auth-plugin --version

# Default target (the last stage): the plain image, identical to `runtime`.
FROM runtime AS default
