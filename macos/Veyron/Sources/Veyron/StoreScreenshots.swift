// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#if APPSTORE && DEBUG
import AppKit
import SwiftUI
import VeyronCore

/// `Veyron --store-snapshots <dir>` (debug builds only): draws the real connect screen and demo pages
/// in off-screen windows and saves 2880x1800 PNGs. It captures no screen and asks for no permission.
@MainActor
enum StoreScreenshots {
    static func runIfRequested() {
        let args = CommandLine.arguments
        guard let i = args.firstIndex(of: "--store-snapshots"), i + 1 < args.count else { return }
        let dir = URL(fileURLWithPath: args[i + 1], isDirectory: true)
        Task { @MainActor in
            do { try await render(into: dir) } catch { fputs("render failed: \(error)\n", stderr); exit(1) }
            exit(0)
        }
        RunLoop.main.run()
    }

    private static func render(into dir: URL) async throws {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        _ = NSApplication.shared
        NSApp.setActivationPolicy(.accessory)

        try await snapshot(ConnectView().environmentObject(AppModel()).frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color.black), to: dir.appendingPathComponent("1-connect.png"))

        let shots: [(String, String, PowerAction?)] = [
            ("2-machines.png", "shop/orchard-web-01", nil),
            ("3-problem.png", "lab/tundra-import", nil),
            ("4-stopped.png", "shop/saffron-cache", .stop),
        ]
        for (name, id, action) in shots {
            let store = MachineStore(source: DemoMachineSource())
            await store.refresh()
            store.select(id)
            await store.loadDetail()
            if let action, let machine = store.selected { await store.power(action, on: machine) }
            let view = VStack(spacing: 0) {
                DemoBanner {}
                Divider()
                MachinesView(store: store)
            }
            try await snapshot(view, to: dir.appendingPathComponent(name))
        }
    }

    private static func snapshot(_ view: some View, to path: URL) async throws {
        let size = CGSize(width: 1440, height: 900)
        let host = NSHostingView(rootView: view.frame(width: size.width, height: size.height)
            .background(Color(nsColor: .windowBackgroundColor)).environment(\.colorScheme, .dark))
        let window = NSWindow(contentRect: CGRect(origin: .zero, size: size), styleMask: [.borderless],
                              backing: .buffered, defer: false)
        window.appearance = NSAppearance(named: .darkAqua)
        window.contentView = host
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }
        try await Task.sleep(nanoseconds: 1_500_000_000)
        guard let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width) * 2,
                                         pixelsHigh: Int(size.height) * 2, bitsPerSample: 8, samplesPerPixel: 4,
                                         hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                                         bytesPerRow: 0, bitsPerPixel: 0) else { throw CocoaError(.fileWriteUnknown) }
        rep.size = size
        host.cacheDisplay(in: host.bounds, to: rep)
        // The App Store refuses screenshots with an alpha channel.
        guard let image = rep.cgImage,
              let flat = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8, bytesPerRow: 0,
                                   space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                   bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { throw CocoaError(.fileWriteUnknown) }
        flat.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        guard let opaque = flat.makeImage(),
              let png = NSBitmapImageRep(cgImage: opaque).representation(using: .png, properties: [:])
        else { throw CocoaError(.fileWriteUnknown) }
        try png.write(to: path)
        print("wrote \(path.lastPathComponent)")
    }
}
#endif
