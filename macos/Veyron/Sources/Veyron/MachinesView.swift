// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import SwiftUI
import VeyronCore

private func statusColor(_ status: String) -> Color {
    switch MachinePhase(status: status) {
    case .running: return .green
    case .paused, .busy: return .yellow
    case .error: return .red
    case .halted, .deleting, .unknown: return .gray
    }
}

private struct StatusBadge: View {
    let status: String
    var body: some View {
        HStack(spacing: 6) {
            Circle().fill(statusColor(status)).frame(width: 8, height: 8)
            Text(status)
        }
        .font(.callout.weight(.medium))
        .padding(.horizontal, 10).padding(.vertical, 4)
        .background(statusColor(status).opacity(0.14), in: Capsule())
    }
}

/// The native list of machines with the selected one's detail beside it.
struct MachinesView: View {
    @ObservedObject var store: MachineStore
    var showConsole: (() -> Void)?
    @State private var filter = ""
    @State private var confirmStop: Machine?

    private var shown: [Machine] {
        let q = filter.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return store.machines }
        return store.machines.filter { "\($0.name) \($0.namespace) \($0.status) \($0.ip)".lowercased().contains(q) }
    }

    var body: some View {
        Group {
            if store.problem == .signedOut {
                message("Sign in to see your machines",
                        "Sign in on the Console tab. These pages use that sign-in.",
                        button: showConsole.map { ("Open Console", $0) })
            } else if !store.loaded {
                ProgressView("Loading machines…").frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if store.machines.isEmpty, let failure = store.failure {
                message("Couldn't load machines", failure, button: ("Try Again", { Task { await store.refresh() } }))
            } else if store.machines.isEmpty {
                message("No machines yet", "Create a machine in the console and it appears here.",
                        button: showConsole.map { ("Open Console", $0) })
            } else {
                HStack(spacing: 0) {
                    list.frame(width: 380)
                    Divider()
                    detail.frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .alert("Stop \(confirmStop?.name ?? "machine")?", isPresented: Binding(
            get: { confirmStop != nil }, set: { if !$0 { confirmStop = nil } }), presenting: confirmStop) { machine in
            Button("Stop", role: .destructive) { Task { await store.power(.stop, on: machine) } }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("The machine is powered off. Its disk is kept.")
        }
    }

    private func message(_ title: String, _ text: String, button: (String, () -> Void)?) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "server.rack").font(.system(size: 40)).foregroundStyle(zyvorOrange)
            Text(title).font(.title2.weight(.semibold))
            Text(text).foregroundStyle(.secondary).multilineTextAlignment(.center).frame(maxWidth: 420)
            if let button {
                Button(button.0, action: button.1).buttonStyle(.borderedProminent).tint(zyvorOrange)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .firstTextBaseline) {
                    Text("Machines").font(.title2.weight(.semibold))
                    Spacer()
                    let running = store.machines.filter { MachinePhase(status: $0.status) == .running }.count
                    Text("\(running) of \(store.machines.count) running").font(.callout).foregroundStyle(.secondary)
                }
                TextField("Filter by name, status or address", text: $filter)
                    .textFieldStyle(.roundedBorder)
            }
            .padding(16)
            Divider()
            ScrollView {
                VStack(spacing: 2) {
                    ForEach(shown) { machine in row(machine) }
                }
                .padding(8)
            }
        }
    }

    private func row(_ machine: Machine) -> some View {
        let selected = machine.id == store.selection
        return Button {
            store.select(machine.id)
        } label: {
            HStack(spacing: 10) {
                Circle().fill(statusColor(machine.status)).frame(width: 9, height: 9)
                VStack(alignment: .leading, spacing: 2) {
                    Text(machine.name).font(.body.weight(.medium))
                    Text("\(machine.namespace) · \(machine.cpu) vCPU · \(machine.memory)")
                        .font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                Text(machine.status).font(.caption).foregroundStyle(.secondary)
            }
            .padding(.horizontal, 10).padding(.vertical, 8)
            .background(selected ? zyvorOrange.opacity(0.22) : .clear, in: RoundedRectangle(cornerRadius: 8))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    @ViewBuilder private var detail: some View {
        if let row = store.selected {
            let full = store.detail?.info.id == row.id ? store.detail : nil
            let m = full?.info ?? row
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(m.name).font(.system(size: 28, weight: .semibold))
                            Text("Namespace \(m.namespace)").foregroundStyle(.secondary)
                        }
                        StatusBadge(status: m.status)
                        Spacer()
                        Button { Task { await store.power(.start, on: m) } } label: { Label("Start", systemImage: "play.fill") }
                            .disabled(store.working || !PowerAction.start.isAvailable(for: m))
                        Button { confirmStop = m } label: { Label("Stop", systemImage: "stop.fill") }
                            .disabled(store.working || !PowerAction.stop.isAvailable(for: m))
                    }
                    .controlSize(.large)
                    if let text = store.failure ?? store.notice {
                        banner(text, symbol: store.failure == nil ? "info.circle" : "exclamationmark.triangle", color: zyvorOrange)
                    }
                    if let text = m.message { banner(text, symbol: "exclamationmark.triangle.fill", color: .red) }
                    if let op = m.power_operation {
                        banner("\(op.operation.capitalized) \(op.phase)\(op.reason.map { ": \($0)" } ?? "")",
                               symbol: "arrow.triangle.2.circlepath", color: .yellow)
                    }
                    card("Resources", [("vCPUs", m.cpu), ("Memory", m.memory), ("Root disk", m.disk),
                                       ("Operating system", m.os ?? "")])
                    card("Placement and network", [("Node", m.node), ("IP address", m.ip), ("Access", m.access ?? ""),
                                                   ("Engine", m.backend ?? ""), ("Age", m.age),
                                                   ("Lease ends", m.lease_expires_at ?? "")])
                    if let conditions = full?.conditions, !conditions.isEmpty { conditionCard(conditions) }
                }
                .padding(28)
                .frame(maxWidth: 820, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        } else {
            Text("Select a machine").foregroundStyle(.secondary)
        }
    }

    private func banner(_ text: String, symbol: String, color: Color) -> some View {
        Label(text, systemImage: symbol)
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(color.opacity(0.14), in: RoundedRectangle(cornerRadius: 10))
    }

    private func card(_ title: String, _ rows: [(String, String)]) -> some View {
        box(title) {
            ForEach(rows.filter { $0.0 != "Access" && $0.0 != "Lease ends" || !$0.1.isEmpty }, id: \.0) { label, value in
                HStack(alignment: .top) {
                    Text(label).foregroundStyle(.secondary).frame(width: 160, alignment: .leading)
                    Text(value.isEmpty ? "—" : value).textSelection(.enabled)
                    Spacer()
                }
            }
        }
    }

    private func conditionCard(_ conditions: [MachineCondition]) -> some View {
        box("Conditions") {
            ForEach(Array(conditions.enumerated()), id: \.offset) { _, c in
                HStack(alignment: .top) {
                    Image(systemName: c.status == "True" ? "checkmark.circle.fill" : "minus.circle")
                        .foregroundStyle(c.status == "True" ? .green : .secondary)
                    Text(c.type).frame(width: 138, alignment: .leading)
                    Text([c.reason, c.message].compactMap { $0 }.joined(separator: ": ")).foregroundStyle(.secondary)
                    Spacer()
                }
            }
        }
    }

    private func box<Content: View>(_ title: String, @ViewBuilder _ content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title).font(.headline)
            content()
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 12))
    }
}

/// The machine pages with their own refresh loop.
struct MachinesPane: View {
    @StateObject private var store: MachineStore
    let interval: Double
    var reload: Int
    var showConsole: (() -> Void)?

    init(source: @autoclosure @escaping () -> MachineSource, interval: Double, reload: Int = 0, showConsole: (() -> Void)? = nil) {
        _store = StateObject(wrappedValue: MachineStore(source: source()))
        self.interval = interval
        self.reload = reload
        self.showConsole = showConsole
    }

    var body: some View {
        MachinesView(store: store, showConsole: showConsole)
            .task(id: reload) {
                while !Task.isCancelled {
                    await store.refresh()
                    // Look again sooner while waiting for the person to sign in.
                    let wait = store.problem == .signedOut ? 3 : interval
                    try? await Task.sleep(nanoseconds: UInt64(wait * 1_000_000_000))
                }
            }
    }
}

/// The bar above the demo pages, so sample data is never mistaken for a real server.
struct DemoBanner: View {
    let exit: () -> Void
    var body: some View {
        HStack(spacing: 10) {
            Text("DEMO").font(.caption.weight(.bold))
                .padding(.horizontal, 8).padding(.vertical, 3)
                .background(zyvorOrange, in: Capsule()).foregroundStyle(.black)
            Text("Invented sample data. No server is contacted and nothing here is real.")
                .font(.callout).foregroundStyle(.secondary)
            Spacer()
            Button("Exit Demo", action: exit)
        }
        .padding(.horizontal, 16).padding(.vertical, 8)
    }
}

struct DemoView: View {
    let exit: () -> Void
    var body: some View {
        VStack(spacing: 0) {
            DemoBanner(exit: exit)
            Divider()
            MachinesPane(source: DemoMachineSource(), interval: 3600)
        }
        .background(Color(nsColor: .windowBackgroundColor))
    }
}
