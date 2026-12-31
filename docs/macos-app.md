<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Veyron for macOS

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

**Not tested live**: this was not part of the [live test](reference.md#what-has-been-tested).

`Veyron.app` is a native macOS window around the Veyron console (`/console`), packaged as a signed,
notarized DMG by the script below. The DMG is **not** attached to the GitHub releases (they carry the
CLI binaries, checksums and SBOM); build it with `scripts/package-macos-app.sh` (see below). It adds what a browser tab lacks: its own Dock icon and window, a menu bar status item,
real file pickers for image/ISO uploads, downloads straight to disk, native `prompt()`/`confirm()` dialogs,
fullscreen VNC/serial consoles, and certificate pinning for Veyron's self-signed TLS.

Source: `macos/Veyron` (Swift package, macOS 13+, universal arm64 + x86_64). It has no Xcode project.

## Using it

1. Open the DMG, drag **Veyron** to Applications.
2. First launch asks for your server, e.g. `192.0.2.10:30151` or `veyron.example.com`. HTTPS is required
   (plain `http` only for `localhost`).
3. A fresh install uses a self-signed certificate. The first connection shows its SHA-256 fingerprint; confirm
   it matches your server and the app pins it (trust on first use). If the certificate later changes you get
   a loud warning instead of a silent connection. **Settings** (⌘,) shows the pinned fingerprint and can forget it.
4. Sign in to the console as usual. The login lives in the app's own web data, not in your browser.

Menus: View → Reload (⌘R), Back/Forward (⌘[ ⌘]), Zoom (⌘= ⌘- ⌘0). Server → Open in Browser (⇧⌘O),
Change Server. The menu bar item shows whether the server's `/api/v1/health` answers (checked every 30 s,
never prompting for trust).

Links to other sites open in your browser; the window only ever shows the Veyron console.

## Coming in the next version

These are not released. The Mac App Store version awaiting review does not include the items in this list.

- **Restart, pause and resume** on the Machines page, beside start and stop. Stop and restart ask first.
- **Status filters** (All, Running, Stopped, Problems) and **pinning** machines to the top of the list.
- **Copy** a machine's IP address or an `ssh` command for it.
- **Recent events** for the selected machine.
- **Menu bar:** how many machines are running, and the ones with a problem (up to five).
- **Problem notifications**, off until you turn them on in Settings.
- A new app icon.

The menu bar counts and notifications need you to be signed in to the console.

Also coming in the next version, and already part of the Mac App Store version awaiting review: a native **Machines** page
(⌘1) that lists the server's machines with their status and details, with Start and Stop. It uses the sign-in made on the
**Console** page (⌘2). **Explore demo** on the connect screen shows it with invented sample data, without a server.

## Building

```bash
./scripts/package-macos-app.sh build      # universal Veyron.app, ad-hoc signed, in dist/macos (local testing)
cd macos/Veyron && swift test             # VeyronCore: address parsing, navigation policy, certificate trust
```

`VeyronCore` holds the logic that can be tested without a GUI (server address normalization, which links stay in
the app, trust-on-first-use decisions); `Veyron` is the SwiftUI/WebKit shell.

## Signing and notarizing

```bash
./scripts/package-macos-app.sh release    # ships sources to the signing Mac, then signs, notarizes and packages there
```

This runs on the signing Mac over SSH (set `VEYRON_SIGN_HOST` to its SSH alias):

1. universal release build and `swift test`,
2. `codesign` with the Developer ID Application identity, hardened runtime, secure timestamp,
3. notarize the app with `xcrun notarytool submit --keychain-profile "$VEYRON_NOTARY_PROFILE" --wait`, then `stapler staple`,
4. build `Veyron-<version>.dmg` (with an Applications link), sign, notarize and staple it,
5. `spctl` and `stapler validate` checks, then fetch `dist/macos/Veyron-<version>.dmg` and its `.sha256`.

Settings: `VEYRON_SIGN_IDENTITY`, `VEYRON_NOTARY_PROFILE`. The notary API key stays in the signing Mac's
keychain profile; the script never reads or copies it. The version comes from `Cargo.toml`; the build number is
the git commit count. A rejected notarization prints Apple's log.

To check a downloaded DMG: `spctl -a -vvv -t open --context context:primary-signature Veyron-<version>.dmg`
should print `source=Notarized Developer ID`.
