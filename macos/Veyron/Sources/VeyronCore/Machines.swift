// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import Foundation

/// One entry of `GET /api/v1/vms` (the server's `VmInfo`), which `GET /api/v1/vms/:ns/:name`
/// also returns as `info`.
public struct Machine: Decodable, Identifiable, Equatable {
    public struct PowerOperation: Decodable, Equatable {
        public var operation: String
        public var phase: String
        public var reason: String?
        public init(operation: String, phase: String, reason: String? = nil) {
            self.operation = operation
            self.phase = phase
            self.reason = reason
        }
    }

    public var name: String
    public var namespace: String
    public var status: String
    public var cpu: String
    public var memory: String
    public var age: String
    public var ready: Bool
    public var disk: String
    public var ip: String
    public var node: String
    public var os: String?
    public var access: String?
    public var message: String?
    public var backend: String?
    public var power_operation: PowerOperation?
    public var lease_expires_at: String?

    public var id: String { "\(namespace)/\(name)" }

    public init(name: String, namespace: String, status: String, cpu: String, memory: String, age: String,
                disk: String, ip: String, node: String, os: String? = nil, access: String? = nil,
                message: String? = nil, backend: String? = nil) {
        self.name = name
        self.namespace = namespace
        self.status = status
        self.cpu = cpu
        self.memory = memory
        self.age = age
        self.ready = status == "Running"
        self.disk = disk
        self.ip = ip
        self.node = node
        self.os = os
        self.access = access
        self.message = message
        self.backend = backend
    }
}

public struct MachineCondition: Decodable, Equatable {
    public var type: String
    public var status: String
    public var reason: String?
    public var message: String?
    public init(type: String, status: String, reason: String? = nil, message: String? = nil) {
        self.type = type
        self.status = status
        self.reason = reason
        self.message = message
    }
}

public struct MachineDetail: Equatable {
    public var info: Machine
    public var conditions: [MachineCondition]
    public init(info: Machine, conditions: [MachineCondition]) {
        self.info = info
        self.conditions = conditions
    }
}

/// What a status string means for the power buttons; the same rules as the console's `vmActions.js`.
public enum MachinePhase: Equatable {
    case running, paused, halted, busy, error, deleting, unknown

    public init(status: String) {
        let p = status.lowercased().filter { !" …._-\t".contains($0) }
        let busy = ["pending", "starting", "provisioning", "installing", "stopping", "migrating",
                    "terminating", "scheduling", "scheduled", "waitingforvolume"]
        if p.hasPrefix("deleting") { self = .deleting }
        else if p == "running" || p == "ready" { self = .running }
        else if p.hasPrefix("paus") { self = .paused }
        else if ["halted", "stopped", "shutoff", "succeeded"].contains(p) { self = .halted }
        else if busy.contains(where: p.hasPrefix) { self = .busy }
        else if ["error", "failed", "crashloopbackoff", "errorunschedulable"].contains(p) { self = .error }
        else { self = .unknown }
    }
}

public enum PowerAction: String, CaseIterable {
    case start, stop, restart, pause, unpause

    public var title: String { self == .unpause ? "Resume" : rawValue.capitalized }

    public func isAvailable(for machine: Machine) -> Bool {
        // A restart or resize still under way: only a Stop may interrupt it.
        if let op = machine.power_operation, op.phase == "stopping" { return self == .stop }
        switch MachinePhase(status: machine.status) {
        case .running: return self == .stop || self == .restart || self == .pause
        case .paused: return self == .stop || self == .unpause
        case .halted: return self == .start
        case .error, .unknown: return self == .start || self == .stop
        case .busy, .deleting: return false
        }
    }
}

public enum MachineAPIError: Error, Equatable, LocalizedError {
    case signedOut
    case server(status: Int, message: String)
    case badResponse

    public var errorDescription: String? {
        switch self {
        case .signedOut: return "Sign in on the Console tab to see your machines."
        case .server(let status, let message): return "The server answered \(status): \(message)"
        case .badResponse: return "The server's answer could not be read."
        }
    }
}

/// Requests and replies of the server's machine routes.
public enum MachineAPI {
    public static func listRequest(_ origin: URL, token: String) -> URLRequest {
        request(origin, path: "/api/v1/vms", query: "namespace=all", token: token)
    }

    public static func detailRequest(_ origin: URL, namespace: String, name: String, token: String) -> URLRequest {
        request(origin, path: machinePath(namespace, name), token: token)
    }

    public static func powerRequest(_ origin: URL, _ action: PowerAction, namespace: String, name: String, token: String) -> URLRequest {
        var r = request(origin, path: machinePath(namespace, name) + "/" + action.rawValue, token: token)
        r.httpMethod = "POST"
        r.timeoutInterval = 120
        return r
    }

    public static func eventsRequest(_ origin: URL, namespace: String, name: String, token: String) -> URLRequest {
        request(origin, path: machinePath(namespace, name) + "/events", token: token)
    }

    private static func machinePath(_ namespace: String, _ name: String) -> String {
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-_")
        func enc(_ s: String) -> String { s.addingPercentEncoding(withAllowedCharacters: allowed) ?? "" }
        return "/api/v1/vms/\(enc(namespace))/\(enc(name))"
    }

    private static func request(_ origin: URL, path: String, query: String? = nil, token: String) -> URLRequest {
        var parts = URLComponents(url: origin, resolvingAgainstBaseURL: false)!
        parts.percentEncodedPath = path
        parts.percentEncodedQuery = query
        var r = URLRequest(url: parts.url!)
        r.setValue(token, forHTTPHeaderField: "X-API-Key")
        r.setValue("application/json", forHTTPHeaderField: "Accept")
        r.timeoutInterval = 20
        return r
    }

    private struct Envelope<T: Decodable>: Decodable { var data: T }
    private struct Failure: Decodable {
        struct Detail: Decodable { var message: String }
        var error: Detail?
        var message: String?
    }
    private struct Message: Decodable { var message: String }
    private struct Detail: Decodable {
        struct Status: Decodable { var conditions: [MachineCondition]? }
        var info: Machine
        var status: Status?
    }

    public static func check(status: Int, body: Data) throws {
        if status == 401 { throw MachineAPIError.signedOut }
        guard (200..<300).contains(status) else {
            let failure = try? JSONDecoder().decode(Failure.self, from: body)
            // Errors come as {"error":{"message":…}} or as {"error":"CODE","message":…}.
            let flat = (try? JSONSerialization.jsonObject(with: body) as? [String: Any])?["message"] as? String
            let message = failure?.error?.message ?? flat ?? HTTPURLResponse.localizedString(forStatusCode: status)
            throw MachineAPIError.server(status: status, message: message)
        }
    }

    public static func decodeList(_ body: Data) throws -> [Machine] {
        try decode([Machine].self, body)
    }

    public static func decodeDetail(_ body: Data) throws -> MachineDetail {
        let d = try decode(Detail.self, body)
        return MachineDetail(info: d.info, conditions: d.status?.conditions ?? [])
    }

    public static func decodeEvents(_ body: Data) throws -> [MachineEvent] {
        try decode([MachineEvent].self, body)
    }

    public static func decodeMessage(_ body: Data) throws -> String {
        try decode(Message.self, body).message
    }

    private static func decode<T: Decodable>(_ type: T.Type, _ body: Data) throws -> T {
        do { return try JSONDecoder().decode(Envelope<T>.self, from: body).data }
        catch { throw MachineAPIError.badResponse }
    }
}
