import VeyronCore
import WebKit

/// The one console web view, so menu commands can reach it.
@MainActor
final class WebController {
    static let shared = WebController()
    weak var webView: WKWebView?
    private let zoomKey = "pageZoom"

    /// The console's sign-in, read from the web view, and only while it is on this server.
    func consoleToken(for server: URL) async -> String? {
        guard let web = webView, let url = web.url, ServerAddress.sameOrigin(url, server) else { return nil }
        return try? await web.evaluateJavaScript("localStorage.getItem('veyron_auth_token') || ''") as? String
    }

    func reload() { webView?.reloadFromOrigin() }
    func back() { webView?.goBack() }
    func forward() { webView?.goForward() }

    var zoom: CGFloat {
        get {
            let z = UserDefaults.standard.double(forKey: zoomKey)
            return z == 0 ? 1 : CGFloat(z)
        }
        set {
            let z = min(max(newValue, 0.5), 2.5)
            UserDefaults.standard.set(Double(z), forKey: zoomKey)
            webView?.pageZoom = z
        }
    }

    func zoomIn() { zoom += 0.1 }
    func zoomOut() { zoom -= 0.1 }
    func zoomReset() { zoom = 1 }
}
