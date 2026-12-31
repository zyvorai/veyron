// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import Foundation

/// The invented machines behind "Explore demo". Names are fictional and the addresses come from the
/// documentation ranges (RFC 5737). Start and stop only change this in-memory copy.
public struct DemoFleet {
    public private(set) var machines: [Machine] = [
        Machine(name: "orchard-web-01", namespace: "shop", status: "Running", cpu: "4", memory: "8Gi", age: "12d",
                disk: "40Gi", ip: "192.0.2.21", node: "demo-node-a", os: "Ubuntu 24.04", backend: "qemu"),
        Machine(name: "orchard-web-02", namespace: "shop", status: "Running", cpu: "4", memory: "8Gi", age: "12d",
                disk: "40Gi", ip: "192.0.2.22", node: "demo-node-b", os: "Ubuntu 24.04", backend: "qemu"),
        Machine(name: "lantern-db", namespace: "shop", status: "Running", cpu: "8", memory: "32Gi", age: "41d",
                disk: "200Gi", ip: "192.0.2.30", node: "demo-node-c", os: "Debian 12", backend: "qemu"),
        Machine(name: "pebble-build", namespace: "lab", status: "Stopped", cpu: "16", memory: "32Gi", age: "6d",
                disk: "120Gi", ip: "", node: "", os: "Fedora 42", backend: "qemu"),
        Machine(name: "quill-windows", namespace: "lab", status: "Paused", cpu: "4", memory: "16Gi", age: "3d",
                disk: "80Gi", ip: "198.51.100.14", node: "demo-node-b", os: "Windows Server 2025", backend: "qemu"),
        Machine(name: "saffron-cache", namespace: "shop", status: "Running", cpu: "2", memory: "4Gi", age: "19d",
                disk: "20Gi", ip: "192.0.2.41", node: "demo-node-a", os: "Alpine 3.22", backend: "flux-vm"),
        Machine(name: "tundra-import", namespace: "lab", status: "Failed", cpu: "2", memory: "4Gi", age: "2h",
                disk: "30Gi", ip: "", node: "demo-node-c", os: "Rocky Linux 9",
                message: "Sample problem: the root disk image could not be downloaded.", backend: "qemu"),
    ]

    public init() {}

    public func detail(id: String) -> MachineDetail? {
        guard let m = machines.first(where: { $0.id == id }) else { return nil }
        let running = MachinePhase(status: m.status) == .running
        var conditions = [
            MachineCondition(type: "Scheduled", status: m.node.isEmpty ? "False" : "True",
                             reason: m.node.isEmpty ? "PoweredOff" : "Assigned"),
            MachineCondition(type: "Ready", status: running ? "True" : "False",
                             reason: running ? "GuestRunning" : m.status),
        ]
        if let message = m.message {
            conditions.append(MachineCondition(type: "ImageReady", status: "False", reason: "DownloadFailed", message: message))
        }
        return MachineDetail(info: m, conditions: conditions)
    }

    public func events(id: String) -> [MachineEvent] {
        guard let m = machines.first(where: { $0.id == id }) else { return [] }
        if let message = m.message {
            return [MachineEvent(type: "Warning", reason: "DownloadFailed", message: message, timestamp: "2026-01-15T09:12:00Z")]
        }
        return [MachineEvent(type: "Normal", reason: "Sample", message: "Sample event for \(m.name).", timestamp: "2026-01-15T08:00:00Z")]
    }

    /// Changes the sample machine on screen; nothing is sent anywhere.
    public mutating func apply(_ action: PowerAction, id: String) {
        guard let i = machines.firstIndex(where: { $0.id == id }), action.isAvailable(for: machines[i]) else { return }
        var m = machines[i]
        switch action {
        case .start, .restart, .unpause: m.status = "Running"
        case .stop: m.status = "Stopped"
        case .pause: m.status = "Paused"
        }
        m.ready = m.status == "Running"
        m.message = nil
        if action != .stop {
            if m.node.isEmpty { m.node = "demo-node-a" }
            if m.ip.isEmpty { m.ip = "192.0.2.\(100 + i)" }
        } else {
            m.node = ""
            m.ip = ""
        }
        machines[i] = m
    }
}
