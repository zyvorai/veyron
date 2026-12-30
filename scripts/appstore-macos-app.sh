#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Mac App Store build of Veyron.app (sandboxed, -D APPSTORE). The Developer ID build is package-macos-app.sh.
#
#   ./scripts/appstore-macos-app.sh selftest [version] [build]   unit tests, then an ad-hoc signed sandboxed app tested against local servers
#   ./scripts/appstore-macos-app.sh package  [version] [build]   signed .pkg for App Store Connect (does not upload)
#
# package needs APP_CERT and PKG_CERT (SHA-1), KEYCHAIN (unlocked) and PROFILE (a Mac App Store
# .provisionprofile for dev.zyvor.veyron). TEAM defaults to NX667LTDQ2.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG="$ROOT/macos/Veyron"
MODE="${1:-}"
VERSION="${2:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)}"
BUILD="${3:-$(git -C "$ROOT" rev-list --count HEAD 2>/dev/null || echo 1)}"
TEAM="${TEAM:-NX667LTDQ2}"
BID=dev.zyvor.veyron
SCRATCH="$PKG/.build-store"
OUT="$SCRATCH/appstore"
APP="$OUT/Veyron.app"

case "$MODE" in
  selftest) BID=$BID.selftest ;;
  package)
    : "${APP_CERT:?}" "${PKG_CERT:?}" "${KEYCHAIN:?}" "${PROFILE:?}"
    [[ -f "$PROFILE" ]] || { echo "no such profile: $PROFILE" >&2; exit 1; } ;;
  *) sed -n '6,12p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac

cd "$PKG"
if [[ $MODE == selftest ]]; then
  swift test --scratch-path "$SCRATCH" -Xswiftc -DAPPSTORE
fi
flags=(-c release --arch arm64 --arch x86_64 --scratch-path "$SCRATCH" -Xswiftc -DAPPSTORE)
swift build "${flags[@]}"
bin="$(swift build "${flags[@]}" --show-bin-path)/Veyron"

rm -rf "$OUT"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$bin" "$APP/Contents/MacOS/Veyron"
cp Resources/PrivacyInfo.xcprivacy "$APP/Contents/Resources/"

iconset="$OUT/AppIcon.iconset"
mkdir -p "$iconset"
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" Resources/AppIcon-1024.png --out "$iconset/icon_${s}x${s}.png" >/dev/null
  sips -z "$((s * 2))" "$((s * 2))" Resources/AppIcon-1024.png --out "$iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$APP/Contents/Resources/AppIcon.icns"
rm -rf "$iconset"

plist="$APP/Contents/Info.plist"
sed -e "s/@VERSION@/$VERSION/" -e "s/@BUILD@/$BUILD/" Resources/Info.plist.in >"$plist"
set_key() { plutil -replace "$1" "$2" "$3" "$plist"; }
set_key CFBundleIdentifier -string "$BID"
set_key ITSAppUsesNonExemptEncryption -bool NO
set_key CFBundleSupportedPlatforms -json '["MacOSX"]'
sdkv="$(xcrun --sdk macosx --show-sdk-version)"
sdkb="$(xcrun --sdk macosx --show-sdk-build-version)"
xv="$(xcodebuild -version | awk 'NR==1{split($2,a,"."); printf "%02d%d%d", a[1], a[2], a[3]}')"
set_key DTPlatformName -string macosx
set_key DTPlatformVersion -string "$sdkv"
set_key DTPlatformBuild -string "$sdkb"
set_key DTSDKName -string "macosx$sdkv"
set_key DTSDKBuild -string "$sdkb"
set_key DTXcode -string "$xv"
set_key DTXcodeBuild -string "$(xcodebuild -version | awk 'NR==2{print $3}')"
set_key DTCompiler -string com.apple.compilers.llvm.clang.1_0
set_key BuildMachineOSBuild -string "$(sw_vers -buildVersion)"
plutil -lint "$plist" Resources/PrivacyInfo.xcprivacy >/dev/null

ent="$OUT/entitlements.plist"
cp Resources/AppStore.entitlements "$ent"

if [[ $MODE == package ]]; then
  plutil -insert 'com\.apple\.application-identifier' -string "$TEAM.$BID" "$ent"
  plutil -insert 'com\.apple\.developer\.team-identifier' -string "$TEAM" "$ent"
  cp "$PROFILE" "$APP/Contents/embedded.provisionprofile"
  xattr -cr "$APP"
  codesign --force --timestamp --keychain "$KEYCHAIN" --sign "$APP_CERT" --entitlements "$ent" "$APP"
  codesign --verify --strict "$APP"
  out="$OUT/Veyron-$VERSION-$BUILD.pkg"
  productbuild --component "$APP" /Applications --sign "$PKG_CERT" --keychain "$KEYCHAIN" "$out"
  echo "$out"
  exit
fi

codesign --force --sign - --entitlements "$ent" "$APP"
codesign --verify --strict "$APP"

# Local servers for the self-test: plain HTTP, and HTTPS with a throwaway self-signed certificate.
tmp="$(mktemp -d)"
pids=()
cleanup() { [[ ${#pids[@]} -eq 0 ]] || kill "${pids[@]}" 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT
mkdir -p "$tmp/www/api/v1" "$tmp/www/console"
echo '{"status":"ok"}' >"$tmp/www/api/v1/health"
echo "<!doctype html><title>Veyron</title><script>localStorage.setItem('veyron_auth_token','selftest-token')</script>console" \
  >"$tmp/www/console/index.html"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost \
  -addext 'subjectAltName=DNS:localhost,IP:127.0.0.1' -addext 'extendedKeyUsage=serverAuth' \
  -keyout "$tmp/key.pem" -out "$tmp/cert.pem" 2>/dev/null
cat >"$tmp/serve.py" <<'PY'
import functools, http.server, json, ssl, sys
root, portfile = sys.argv[1], sys.argv[2]
machine = dict(name="selftest-vm", namespace="lab", status="Running", cpu="1", memory="1Gi",
               age="1d", ready=True, disk="N/A", ip="192.0.2.5", node="n1")

class Handler(http.server.SimpleHTTPRequestHandler):
    # The machine routes of the server, enough for the native pages; everything else is a file.
    def answer(self, data):
        ok = self.headers.get("X-API-Key") == "selftest-token"
        body = json.dumps({"data": data} if ok else {"error": "UNAUTHORIZED"}).encode()
        self.send_response(200 if ok else 401)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/api/v1/vms?namespace=all":
            self.answer([machine])
        elif self.path == "/api/v1/vms/lab/selftest-vm":
            self.answer({"info": machine, "status": {"conditions": [{"type": "Ready", "status": "True"}]}})
        else:
            super().do_GET()

    def do_POST(self):
        if self.path == "/api/v1/vms/lab/selftest-vm/stop":
            machine["status"] = "Stopped"
            self.answer({"message": "VM 'selftest-vm' stopped"})
        else:
            self.send_error(404)

handler = functools.partial(Handler, directory=root)
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
if len(sys.argv) > 3:
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(sys.argv[3], sys.argv[4])
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
with open(portfile, "w") as f:
    f.write(str(server.server_port))
server.serve_forever()
PY
python3 -I "$tmp/serve.py" "$tmp/www" "$tmp/http.port" 2>/dev/null & pids+=($!); disown
python3 -I "$tmp/serve.py" "$tmp/www" "$tmp/https.port" "$tmp/cert.pem" "$tmp/key.pem" 2>/dev/null & pids+=($!); disown
for _ in $(seq 50); do [[ -s "$tmp/http.port" && -s "$tmp/https.port" ]] && break; sleep 0.1; done

# perl's alarm: macOS has no `timeout`, and a sandbox prompt would otherwise hang the run.
perl -e 'alarm 120; exec @ARGV' "$APP/Contents/MacOS/Veyron" --selftest \
  "http://127.0.0.1:$(cat "$tmp/http.port")" "https://localhost:$(cat "$tmp/https.port")"
echo "ad-hoc signed, sandboxed (local testing only): $APP"
