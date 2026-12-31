// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import Foundation

/// One entry of `GET /api/v1/vms/:ns/:name/events`.
public struct MachineEvent: Decodable, Equatable {
    public var type: String
    public var reason: String
    public var message: String
    public var timestamp: String
    public init(type: String, reason: String, message: String, timestamp: String) {
        self.type = type
        self.reason = reason
        self.message = message
        self.timestamp = timestamp
    }
    public var isWarning: Bool { type.lowercased() == "warning" }
}

/// The status filter above the machine list.
public enum MachineFilter: String, CaseIterable, Identifiable {
    case all, running, stopped, problems
    public var id: String { rawValue }
    public var title: String { rawValue.capitalized }

    public func includes(_ machine: Machine) -> Bool {
        switch self {
        case .all: return true
        case .running: return MachinePhase(status: machine.status) == .running
        case .stopped: return MachinePhase(status: machine.status) == .halted
        case .problems: return Fleet.hasProblem(machine)
        }
    }
}

public enum Fleet {
    public static func hasProblem(_ machine: Machine) -> Bool {
        MachinePhase(status: machine.status) == .error || !(machine.message ?? "").isEmpty
    }

    /// Filtered and searched, with pinned machines first and otherwise in the server's order.
    public static func shown(_ machines: [Machine], filter: MachineFilter, search: String, pinned: Set<String>) -> [Machine] {
        let q = search.trimmingCharacters(in: .whitespaces).lowercased()
        let matching = machines.filter { m in
            filter.includes(m) && (q.isEmpty || "\(m.name) \(m.namespace) \(m.status) \(m.ip)".lowercased().contains(q))
        }
        return matching.filter { pinned.contains($0.id) } + matching.filter { !pinned.contains($0.id) }
    }

    /// Machines that have gone into trouble since the last look. Nothing on the first look.
    public static func newProblems(before: [Machine]?, now: [Machine]) -> [Machine] {
        guard let before else { return [] }
        let already = Set(before.filter(hasProblem).map(\.id))
        return now.filter { hasProblem($0) && !already.contains($0.id) }
    }

    /// `ssh` with the machine's address, or nil when it has none or it does not look like an address.
    public static func sshCommand(_ machine: Machine) -> String? {
        let ip = machine.ip.trimmingCharacters(in: .whitespaces)
        let allowed = CharacterSet(charactersIn: "0123456789abcdefABCDEF.:")
        guard !ip.isEmpty, ip.unicodeScalars.allSatisfy(allowed.contains) else { return nil }
        return "ssh \(ip)"
    }
}
