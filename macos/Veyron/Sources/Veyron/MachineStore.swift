// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import Foundation
import VeyronCore

/// Where the native machine pages get their data.
@MainActor
protocol MachineSource {
    func list() async throws -> [Machine]
    func detail(of machine: Machine) async throws -> MachineDetail
    func events(of machine: Machine) async throws -> [MachineEvent]
    /// Returns what to tell the person afterwards.
    func power(_ action: PowerAction, _ machine: Machine) async throws -> String
}

/// The connected server, using the sign-in the person made on the Console tab.
@MainActor
final class LiveMachineSource: MachineSource {
    private let server: URL
    private let token: () async -> String?
    private let session = URLSession(configuration: .ephemeral, delegate: TrustedSessionDelegate(), delegateQueue: nil)

    init(server: URL, token: @escaping () async -> String?) {
        self.server = server
        self.token = token
    }

    private func send(_ build: (String) -> URLRequest) async throws -> Data {
        guard let token = await token(), !token.isEmpty else { throw MachineAPIError.signedOut }
        let (data, response) = try await session.data(for: build(token))
        guard let http = response as? HTTPURLResponse else { throw MachineAPIError.badResponse }
        try MachineAPI.check(status: http.statusCode, body: data)
        return data
    }

    func list() async throws -> [Machine] {
        try MachineAPI.decodeList(await send { MachineAPI.listRequest(server, token: $0) })
    }

    func detail(of machine: Machine) async throws -> MachineDetail {
        try MachineAPI.decodeDetail(await send {
            MachineAPI.detailRequest(server, namespace: machine.namespace, name: machine.name, token: $0)
        })
    }

    func events(of machine: Machine) async throws -> [MachineEvent] {
        try MachineAPI.decodeEvents(await send {
            MachineAPI.eventsRequest(server, namespace: machine.namespace, name: machine.name, token: $0)
        })
    }

    func power(_ action: PowerAction, _ machine: Machine) async throws -> String {
        try MachineAPI.decodeMessage(await send {
            MachineAPI.powerRequest(server, action, namespace: machine.namespace, name: machine.name, token: $0)
        })
    }

    deinit { session.finishTasksAndInvalidate() }
}

/// Invented data held in memory. It has no way to reach a network.
@MainActor
final class DemoMachineSource: MachineSource {
    private var fleet = DemoFleet()

    func list() async throws -> [Machine] { fleet.machines }

    func detail(of machine: Machine) async throws -> MachineDetail {
        guard let detail = fleet.detail(id: machine.id) else { throw MachineAPIError.badResponse }
        return detail
    }

    func events(of machine: Machine) async throws -> [MachineEvent] { fleet.events(id: machine.id) }

    func power(_ action: PowerAction, _ machine: Machine) async throws -> String {
        fleet.apply(action, id: machine.id)
        return "Demo: nothing was sent. Only this sample changed."
    }
}

@MainActor
final class MachineStore: ObservableObject {
    @Published private(set) var machines: [Machine] = []
    @Published var selection: Machine.ID?
    @Published private(set) var detail: MachineDetail?
    @Published private(set) var problem: MachineAPIError?
    @Published private(set) var failure: String?
    @Published private(set) var notice: String?
    @Published private(set) var loaded = false
    @Published private(set) var working = false
    @Published private(set) var events: [MachineEvent] = []
    /// Pinned machine ids, kept on this Mac.
    @Published private(set) var pinned = Set(UserDefaults.standard.stringArray(forKey: "pinnedMachines") ?? [])

    private let source: MachineSource

    init(source: MachineSource) { self.source = source }

    var selected: Machine? { machines.first { $0.id == selection } }

    func togglePin(_ id: Machine.ID) {
        if pinned.contains(id) { pinned.remove(id) } else { pinned.insert(id) }
        UserDefaults.standard.set(pinned.sorted(), forKey: "pinnedMachines")
    }

    func refresh() async {
        do {
            machines = try await source.list()
            problem = nil
            failure = nil
            if selected == nil { selection = machines.first?.id }
            await loadDetail()
        } catch {
            report(error)
            if problem == .signedOut { machines = []; detail = nil }
        }
        loaded = true
    }

    func loadDetail() async {
        guard let machine = selected else { detail = nil; return }
        do {
            let fresh = try await source.detail(of: machine)
            if fresh.info.id == selection { detail = fresh }
        } catch {
            // The list row still shows; only the conditions are missing.
            if detail?.info.id != machine.id { detail = nil }
        }
        // Events are extra: a server or role that refuses them still shows the machine.
        let latest = (try? await source.events(of: machine)) ?? []
        if machine.id == selection { events = latest }
    }

    func select(_ id: Machine.ID?) {
        guard id != selection else { return }
        selection = id
        detail = nil
        events = []
        notice = nil
        Task { await loadDetail() }
    }

    func power(_ action: PowerAction, on machine: Machine) async {
        working = true
        notice = nil
        do {
            let message = try await source.power(action, machine)
            await refresh()
            notice = message
        } catch {
            await refresh()
            report(error)
        }
        working = false
    }

    private func report(_ error: Error) {
        problem = error as? MachineAPIError
        failure = error.localizedDescription
    }
}
