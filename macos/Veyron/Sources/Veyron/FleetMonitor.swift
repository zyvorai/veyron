// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import Foundation
import UserNotifications
import VeyronCore

/// Keeps the menu bar's machine counts current, and tells the person when a machine gets into trouble.
@MainActor
final class FleetMonitor: ObservableObject {
    static let notifyKey = "notifyProblems"

    /// nil until a list has been read with the console's sign-in.
    @Published private(set) var machines: [Machine]?

    private var server: URL?
    private var source: LiveMachineSource?
    /// The console's sign-in, held in memory only so that counts stay current with the window closed.
    private var token: String?

    func refresh(server newServer: URL?) async {
        if newServer != server {
            server = newServer
            machines = nil
            token = nil
            source = newServer.map { url in
                LiveMachineSource(server: url) { [weak self] in await self?.signIn(for: url) }
            }
        }
        guard let source else { return }
        do {
            let fresh = try await source.list()
            guard server == newServer else { return }
            announce(Fleet.newProblems(before: machines, now: fresh))
            machines = fresh
        } catch {
            if error as? MachineAPIError == .signedOut { token = nil; machines = nil }
        }
    }

    private func signIn(for url: URL) async -> String? {
        if let live = await WebController.shared.consoleToken(for: url) {
            token = live.isEmpty ? nil : live
        }
        return server == url ? token : nil
    }

    private func announce(_ problems: [Machine]) {
        guard UserDefaults.standard.bool(forKey: Self.notifyKey) else { return }
        for machine in problems.prefix(5) {
            let content = UNMutableNotificationContent()
            content.title = "\(machine.name) needs attention"
            content.body = machine.message ?? "Status: \(machine.status)"
            UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: machine.id, content: content, trigger: nil))
        }
    }
}
