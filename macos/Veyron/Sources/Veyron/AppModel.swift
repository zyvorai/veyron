import AppKit
import SwiftUI
import VeyronCore

enum Health: Equatable {
    case unknown, online, offline

    var symbol: String {
        switch self {
        case .unknown: return "server.rack"
        case .online: return "checkmark.seal.fill"
        case .offline: return "exclamationmark.triangle.fill"
        }
    }
}

enum AppSection: String, CaseIterable, Identifiable {
    case machines, console
    var id: String { rawValue }
    var title: String { rawValue.capitalized }
}

@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var server: URL?
    @Published var loadError: String?
    @Published private(set) var health: Health = .unknown
    /// Sample machines instead of a server. Not remembered between launches.
    @Published var demo = false
    @Published var section: AppSection = .console {
        didSet { defaults.set(section.rawValue, forKey: "section") }
    }
    @Published var machinesReload = 0

    private let defaults = UserDefaults.standard
    private let probe = HealthProbe()
    let fleet = FleetMonitor()
    private var timer: Timer?

    var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "dev"
    }

    var serverName: String { server.map(ServerAddress.display) ?? "No server" }

    init() {
        section = defaults.string(forKey: "section").flatMap(AppSection.init) ?? .console
        if let saved = defaults.string(forKey: "serverURL") {
            server = ServerAddress.normalize(saved)
        }
    }

    /// Returns a message when the address cannot be a Veyron server.
    @discardableResult
    func connect(_ raw: String) -> String? {
        guard let origin = ServerAddress.normalize(raw) else {
            return "Enter a host such as 192.0.2.10:30151 or veyron.example.com. HTTPS is required except for localhost."
        }
        demo = false
        server = origin
        loadError = nil
        defaults.set(origin.absoluteString, forKey: "serverURL")
        Task { await refreshHealth() }
        return nil
    }

    func changeServer() {
        server = nil
        loadError = nil
        health = .unknown
        defaults.removeObject(forKey: "serverURL")
        Task { await fleet.refresh(server: nil) }
    }

    func reload() {
        if section == .machines { machinesReload += 1 } else { WebController.shared.reload() }
    }

    func startPolling() {
        guard timer == nil else { return }
        Task { await refreshHealth() }
        timer = Timer.scheduledTimer(withTimeInterval: 30, repeats: true) { [weak self] _ in
            Task { @MainActor in await self?.refreshHealth() }
        }
    }

    func refreshHealth() async {
        guard let server else {
            health = .unknown
            return
        }
        health = await probe.check(server) ? .online : .offline
        if health == .online { await fleet.refresh(server: server) }
    }

    func openInBrowser() {
        if let server { NSWorkspace.shared.open(ServerAddress.consoleURL(server)) }
    }
}
