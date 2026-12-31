import SwiftUI
import UserNotifications
import VeyronCore

/// The Zyvor "Z" mark, drawn natively so it stays sharp at any size.
struct ZMark: Shape {
    func path(in rect: CGRect) -> Path {
        let u = min(rect.width, rect.height) / 18
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: rect.minX + x * u, y: rect.minY + y * u)
        }
        var path = Path()
        path.move(to: p(2, 2))
        path.addLine(to: p(16, 2))
        path.addLine(to: p(6.6, 16))
        path.addLine(to: p(16, 16))
        return path
    }
}

let zyvorOrange = Color(red: 1, green: 0.353, blue: 0.082)

struct RootView: View {
    @EnvironmentObject var model: AppModel

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            if let server = model.server {
                ConnectedView(server: server).id(server)
            } else if model.demo {
                DemoView { model.demo = false }
            } else {
                ConnectView()
            }
        }
        .preferredColorScheme(.dark)
    }
}

/// A connected server: the native machine pages, or the full web console. The web view stays
/// alive behind the machine pages because they use its sign-in.
struct ConnectedView: View {
    @EnvironmentObject var model: AppModel
    let server: URL

    var body: some View {
        VStack(spacing: 0) {
            Picker("Page", selection: $model.section) {
                ForEach(AppSection.allCases) { Text($0.title).tag($0) }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(width: 240)
            .padding(8)
            Divider()
            ZStack {
                ConsoleView(server: server, visible: model.section == .console)
                if model.section == .machines {
                    MachinesPane(source: LiveMachineSource(server: server) { await WebController.shared.consoleToken(for: server) },
                                 interval: 10, reload: model.machinesReload) { model.section = .console }
                }
                if let error = model.loadError {
                    LoadErrorCard(message: error)
                }
            }
        }
    }
}

struct ConnectView: View {
    @EnvironmentObject var model: AppModel
    @State private var address = ""
    @State private var problem: String?

    var body: some View {
        VStack(spacing: 22) {
            ZMark()
                .stroke(zyvorOrange, style: StrokeStyle(lineWidth: 2.6 * 5, lineCap: .round, lineJoin: .round))
                .frame(width: 90, height: 90)
                .shadow(color: zyvorOrange.opacity(0.45), radius: 18)
            VStack(spacing: 6) {
                Text("Connect to Veyron").font(.system(size: 26, weight: .semibold))
                Text("Enter the address of your Veyron server.")
                    .foregroundStyle(.secondary)
            }
            TextField("192.0.2.10:30151", text: $address)
                .textFieldStyle(.roundedBorder)
                .font(.system(size: 15, design: .monospaced))
                .frame(width: 320)
                .onSubmit(connect)
                .accessibilityLabel("Server address")
            if let problem {
                Text(problem).font(.callout).foregroundStyle(.red)
                    .frame(width: 360).multilineTextAlignment(.center)
            }
            Button("Connect", action: connect)
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
                .tint(zyvorOrange)
                .controlSize(.large)
                .disabled(address.trimmingCharacters(in: .whitespaces).isEmpty)
            VStack(spacing: 6) {
                Button("Explore demo") { model.demo = true }
                    .controlSize(.large)
                Text("No server needed. Shows sample machines; nothing is real.")
                    .font(.footnote).foregroundStyle(.secondary)
            }
            Text("A fresh Veyron install uses a self-signed certificate. The first time you connect, you will be asked to confirm its fingerprint.")
                .font(.footnote).foregroundStyle(.tertiary)
                .frame(width: 380).multilineTextAlignment(.center)
        }
        .padding(40)
    }

    private func connect() {
        problem = model.connect(address)
    }
}

struct LoadErrorCard: View {
    @EnvironmentObject var model: AppModel
    let message: String

    var body: some View {
        VStack(spacing: 14) {
            Image(systemName: "bolt.horizontal.circle").font(.system(size: 34)).foregroundStyle(zyvorOrange)
            Text("Can't reach \(model.serverName)").font(.headline)
            Text(message).font(.callout).foregroundStyle(.secondary)
                .multilineTextAlignment(.center).frame(maxWidth: 360)
            HStack {
                Button("Change Server") { model.changeServer() }
                Button("Try Again") {
                    model.loadError = nil
                    WebController.shared.reload()
                }
                .buttonStyle(.borderedProminent).tint(zyvorOrange)
            }
        }
        .padding(28)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 16))
        .shadow(radius: 24)
    }
}

struct SettingsView: View {
    @EnvironmentObject var model: AppModel
    @State private var address = ""
    @State private var problem: String?
    @State private var pinnedFingerprint: String?
    @AppStorage(FleetMonitor.notifyKey) private var notify = false
    @State private var notifyRefused = false

    var body: some View {
        Form {
            Section("Server") {
                TextField("Address", text: $address, prompt: Text("host:30151"))
                    .font(.system(.body, design: .monospaced))
                    .onSubmit(save)
                if let problem { Text(problem).font(.callout).foregroundStyle(.red) }
                HStack {
                    Button("Save", action: save).keyboardShortcut(.defaultAction)
                    Button("Disconnect") {
                        model.changeServer()
                        address = ""
                    }
                    .disabled(model.server == nil)
                }
            }
            Section("Trusted certificate") {
                if let fp = pinnedFingerprint, let host = model.server?.host {
                    Text(CertFingerprint.display(fp))
                        .font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                    Button("Forget certificate for \(host)") {
                        TrustHandler.shared.pins.forget(host)
                        pinnedFingerprint = nil
                    }
                } else {
                    Text("No pinned certificate. The server's own certificate is trusted by macOS, or you have not connected yet.")
                        .font(.callout).foregroundStyle(.secondary)
                }
            }
            Section("Notifications") {
                Toggle("Tell me when a machine has a problem", isOn: $notify)
                    .onChange(of: notify) { on in
                        guard on else { return }
                        Task {
                            let allowed = (try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound])) ?? false
                            notifyRefused = !allowed
                            if !allowed { notify = false }
                        }
                    }
                if notifyRefused {
                    Text("macOS did not allow notifications. Allow Veyron in System Settings > Notifications.")
                        .font(.callout).foregroundStyle(.secondary)
                }
            }
            Section {
                LabeledContent("Version", value: model.version)
            }
        }
        .formStyle(.grouped)
        .frame(width: 480, height: 500)
        .onAppear(perform: refresh)
        .onChange(of: model.server) { _ in refresh() }
    }

    private func refresh() {
        address = model.server.map(ServerAddress.display) ?? ""
        pinnedFingerprint = model.server?.host.flatMap { TrustHandler.shared.pins.pinned(for: $0) }
    }

    private func save() {
        problem = model.connect(address)
        if problem == nil { refresh() }
    }
}

struct MenuBarContent: View {
    @EnvironmentObject var model: AppModel
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Group {
            switch model.health {
            case .online: Text("\(model.serverName) is online")
            case .offline: Text("\(model.serverName) is unreachable")
            case .unknown: Text(model.server == nil ? "Not connected" : "Checking \(model.serverName)")
            }
        }
        FleetMenu(fleet: model.fleet) {
            model.section = .machines
            openWindow(id: "main")
            NSApp.activate(ignoringOtherApps: true)
        }
        Divider()
        Button("Open Veyron") {
            openWindow(id: "main")
            NSApp.activate(ignoringOtherApps: true)
        }
        Button("Open in Browser") { model.openInBrowser() }.disabled(model.server == nil)
        Button("Check Now") { Task { await model.refreshHealth() } }.disabled(model.server == nil)
        Divider()
        Button("Quit Veyron") { NSApp.terminate(nil) }.keyboardShortcut("q")
    }
}

/// Machine counts and the ones in trouble, in the menu bar menu.
struct FleetMenu: View {
    @ObservedObject var fleet: FleetMonitor
    let open: () -> Void

    var body: some View {
        if let machines = fleet.machines {
            Divider()
            Text("\(machines.filter { MachineFilter.running.includes($0) }.count) of \(machines.count) machines running")
            ForEach(machines.filter(Fleet.hasProblem).prefix(5)) { machine in
                Button("\(machine.name): \(machine.status)", action: open)
            }
        }
    }
}
