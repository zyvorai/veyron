// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#if APPSTORE
import AppKit
import VeyronCore
import WebKit

/// `Veyron --selftest <http-url> <https-url>`, run by scripts/appstore-macos-app.sh against local test
/// servers, to check that the signed app can still do its job inside the App Sandbox.
/// The HTTPS server has a self-signed certificate. Exits 0 only if every check passes.
@MainActor
enum StoreSelfTest {
    static func runIfRequested() {
        let args = CommandLine.arguments
        guard let i = args.firstIndex(of: "--selftest"), args.count > i + 2,
              let plain = ServerAddress.normalize(args[i + 1]), let tls = ServerAddress.normalize(args[i + 2]),
              // Only loopback: the HTTPS check pins whatever certificate the server shows.
              [plain, tls].allSatisfy({ ServerAddress.isLoopback($0.host ?? "") })
        else { return }

        var failed = 0, total = 0
        func check(_ name: String, _ ok: Bool) {
            total += 1
            if !ok { failed += 1 }
            print("\(ok ? "ok  " : "FAIL") \(name)")
        }

        check("App Sandbox is on", ProcessInfo.processInfo.environment["APP_SANDBOX_CONTAINER_ID"] != nil)
        check("privacy manifest is bundled", Bundle.main.url(forResource: "PrivacyInfo", withExtension: "xcprivacy") != nil)
        check("icon is bundled", Bundle.main.url(forResource: "AppIcon", withExtension: "icns") != nil)
        check("health probe over http on localhost", wait { await HealthProbe().check(plain) })

        let host = tls.host ?? ""
        TrustHandler.shared.pins.forget(host)
        check("unpinned self-signed certificate is refused", !wait { await HealthProbe().check(tls) })
        if let fingerprint = wait({ await Fingerprint().of(tls) }) {
            TrustHandler.shared.pins.pin(fingerprint, for: host)
            check("pinned self-signed certificate is accepted", wait { await HealthProbe().check(tls) })
        } else {
            check("read the server certificate", false)
        }

        check("web view loads the console over http", load(ServerAddress.consoleURL(plain)))
        check("web view loads the console with the pinned certificate", load(ServerAddress.consoleURL(tls)))
        TrustHandler.shared.pins.forget(host)

        // The native pages: the console signs in, the pages reuse that sign-in.
        let console = WKWebViewConfiguration()
        console.websiteDataStore = .nonPersistent()
        let web = WKWebView(frame: .zero, configuration: console)
        check("console signs in", load(ServerAddress.consoleURL(plain), in: web))
        WebController.shared.webView = web
        let signedOut = LiveMachineSource(server: plain) { nil }
        check("machine pages ask for sign-in without a token", wait {
            do { _ = try await signedOut.list(); return false }
            catch { return error as? MachineAPIError == .signedOut }
        })
        let live = LiveMachineSource(server: plain) { await WebController.shared.consoleToken(for: plain) }
        check("machine list, detail and stop through the console's sign-in", wait {
            do {
                guard let machine = try await live.list().first else { return false }
                let detail = try await live.detail(of: machine)
                _ = try await live.power(.stop, machine)
                let after = try await live.list().first
                return detail.conditions.count == 1 && after?.status == "Stopped"
            } catch {
                print("     \(error.localizedDescription)")
                return false
            }
        })

        // "Replace" in the save panel: the chosen file already exists.
        let chosen = FileManager.default.temporaryDirectory.appendingPathComponent("selftest-\(UUID().uuidString).bin")
        defer { try? FileManager.default.removeItem(at: chosen) }
        try? Data("old".utf8).write(to: chosen)
        check("download replaces an existing file", download(ServerAddress.consoleURL(plain), from: plain, to: chosen)
            && (try? Data(contentsOf: chosen)) != Data("old".utf8))

        let demo = DemoMachineSource()
        check("demo pages have sample machines", wait { (try? await demo.list())?.isEmpty == false })

        print("selftest: \(total - failed)/\(total) passed")
        exit(failed == 0 ? 0 : 1)
    }

    /// Spins the main run loop until the work finishes; the app's own loop has not started yet.
    private static func wait<T>(_ work: @escaping @MainActor () async -> T) -> T {
        var result: T?
        Task { @MainActor in result = await work() }
        while result == nil { RunLoop.main.run(mode: .default, before: Date(timeIntervalSinceNow: 0.05)) }
        return result!
    }

    /// Runs the app's own download handling with the save panel answered.
    private static func download(_ url: URL, from server: URL, to chosen: URL) -> Bool {
        let coordinator = ConsoleView.Coordinator(model: AppModel(), server: server)
        var saved = false
        coordinator.chooseDestination = { _, answer in answer(chosen) }
        var failure: Error?
        coordinator.didSave = { _ in saved = true }
        coordinator.didFail = { failure = $0 }
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        let web = WKWebView(frame: .zero, configuration: config)
        web.startDownload(using: URLRequest(url: url)) { $0.delegate = coordinator }
        let deadline = Date(timeIntervalSinceNow: 20)
        while !saved, failure == nil, Date() < deadline {
            RunLoop.main.run(mode: .default, before: Date(timeIntervalSinceNow: 0.05))
        }
        if let failure { print("     download error: \(failure.localizedDescription)") }
        return saved
    }

    private static func load(_ url: URL) -> Bool {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        return load(url, in: WKWebView(frame: .zero, configuration: config))
    }

    private static func load(_ url: URL, in web: WKWebView) -> Bool {
        let delegate = Loader()
        web.navigationDelegate = delegate
        web.load(URLRequest(url: url))
        let deadline = Date(timeIntervalSinceNow: 20)
        while delegate.result == nil, Date() < deadline {
            RunLoop.main.run(mode: .default, before: Date(timeIntervalSinceNow: 0.05))
        }
        return delegate.result == true
    }

    private final class Loader: NSObject, WKNavigationDelegate {
        var result: Bool?
        func webView(_ webView: WKWebView, didReceive challenge: URLAuthenticationChallenge,
                     completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
            TrustHandler.shared.handle(challenge, interactive: false, completion: completionHandler)
        }
        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { result = true }
        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { result = false }
        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) { result = false }
    }

    /// Reads a server's certificate fingerprint without trusting it.
    private final class Fingerprint: NSObject, URLSessionDelegate, @unchecked Sendable {
        private var seen: String?

        func of(_ url: URL) async -> String? {
            let session = URLSession(configuration: .ephemeral, delegate: self, delegateQueue: nil)
            defer { session.invalidateAndCancel() }
            _ = try? await session.data(for: URLRequest(url: url))
            return seen
        }

        func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge,
                        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
            if let trust = challenge.protectionSpace.serverTrust,
               let leaf = (SecTrustCopyCertificateChain(trust) as? [SecCertificate])?.first {
                seen = CertFingerprint.sha256Hex(of: SecCertificateCopyData(leaf) as Data)
            }
            completionHandler(.cancelAuthenticationChallenge, nil)
        }
    }
}
#endif
