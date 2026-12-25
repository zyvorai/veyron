# Build from source

Build the binary, and work on the code.

[Back to the README](../README.md)

## Build

Building needs Rust 1.85 or newer, Node 22 for the embedded console, and a checkout of
[GuestKit](https://github.com/zyvorai/zyvor-guestkit) at `./guestkit` (a path dependency in `Cargo.toml`), at the commit pinned as
`GUESTKIT_REF` in `.github/workflows/ci.yml`. The pin moves, so do not copy a hash from a document: read it from the
workflow.

```bash
git clone https://github.com/zyvorai/veyron.git && cd veyron
git clone https://github.com/zyvorai/zyvor-guestkit guestkit
REF=$(sed -n 's/^[[:space:]]*GUESTKIT_REF:[[:space:]]*\([0-9a-f]*\).*/\1/p' .github/workflows/ci.yml | head -n1)   # the pinned commit
(cd guestkit && git fetch origin "$REF" && git checkout "$REF")
(cd frontend && npm ci && npm run build)                                 # the binary embeds frontend/dist
RUST_MIN_STACK=8388608 cargo build --release --bin veyron               # target/release/veyron
```

## Develop

```bash
# needs a checkout of zyvorai/zyvor-guestkit at ./guestkit (git fetch origin and git checkout the commit pinned as GUESTKIT_REF in .github/workflows/ci.yml; a plain clone does not include it)
# and a built console (the binary embeds frontend/dist):
(cd frontend && npm ci && npm run build)
make ci                                 # fmt check, clippy, script lint, tests (RUST_MIN_STACK is set for you)
cd frontend && npm install && npm run dev   # console against a local API on :5151
```

Start with [CONTRIBUTING.md](../CONTRIBUTING.md). Report vulnerabilities privately to **security@zyvor.dev**; see [SECURITY.md](../SECURITY.md).
