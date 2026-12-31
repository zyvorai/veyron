import XCTest
@testable import VeyronCore

final class ServerAddressTests: XCTestCase {
    func testNormalizesWhatPeopleType() {
        XCTAssertEqual(ServerAddress.normalize("192.0.2.10:30151")?.absoluteString, "https://192.0.2.10:30151")
        XCTAssertEqual(ServerAddress.normalize("  veyron.example.com  ")?.absoluteString, "https://veyron.example.com")
        XCTAssertEqual(ServerAddress.normalize("https://veyron.example.com/console#/vms")?.absoluteString, "https://veyron.example.com")
        XCTAssertEqual(ServerAddress.normalize("HTTPS://Host.Example:5151/api?x=1")?.absoluteString, "https://Host.Example:5151")
    }

    func testRefusesClearTextAndGarbage() {
        XCTAssertNil(ServerAddress.normalize("http://veyron.example.com"), "http only for loopback")
        XCTAssertEqual(ServerAddress.normalize("http://localhost:5151")?.absoluteString, "http://localhost:5151")
        XCTAssertEqual(ServerAddress.normalize("http://127.0.0.1:5151")?.absoluteString, "http://127.0.0.1:5151")
        for bad in ["", "   ", "not a url", "ftp://host", "javascript:alert(1)", "https://"] {
            XCTAssertNil(ServerAddress.normalize(bad), bad)
        }
    }

    func testDropsCredentialsInTheURL() {
        XCTAssertEqual(ServerAddress.normalize("https://admin:secret@host.example")?.absoluteString, "https://host.example")
    }

    func testURLsAndDisplay() {
        let o = ServerAddress.normalize("host.example:30151")!
        XCTAssertEqual(ServerAddress.consoleURL(o).absoluteString, "https://host.example:30151/console")
        XCTAssertEqual(ServerAddress.healthURL(o).absoluteString, "https://host.example:30151/api/v1/health")
        XCTAssertEqual(ServerAddress.display(o), "host.example:30151")
        XCTAssertEqual(ServerAddress.display(ServerAddress.normalize("host.example")!), "host.example")
    }

    func testSameOriginComparesSchemeHostAndPort() {
        let a = URL(string: "https://host.example:30151/console")!
        XCTAssertTrue(ServerAddress.sameOrigin(a, URL(string: "https://HOST.example:30151/api/v1/vms")!))
        XCTAssertFalse(ServerAddress.sameOrigin(a, URL(string: "https://host.example:5151/")!))
        XCTAssertFalse(ServerAddress.sameOrigin(a, URL(string: "http://host.example:30151/")!))
        XCTAssertFalse(ServerAddress.sameOrigin(a, URL(string: "https://evil.example:30151/")!))
        XCTAssertTrue(ServerAddress.sameOrigin(URL(string: "https://h.example")!, URL(string: "https://h.example:443")!))
    }
}

final class NavigationPolicyTests: XCTestCase {
    let server = URL(string: "https://host.example:30151")!

    func testOwnServerLoadsInTheApp() {
        let u = URL(string: "https://host.example:30151/console#/vms")
        XCTAssertEqual(NavigationPolicy.decide(url: u, server: server, isMainFrame: true), .allow)
    }

    func testOtherSitesOpenInTheBrowser() {
        let u = URL(string: "https://example.com/docs")
        XCTAssertEqual(NavigationPolicy.decide(url: u, server: server, isMainFrame: true), .openExternally)
        XCTAssertEqual(NavigationPolicy.decide(url: u, server: server, isMainFrame: false), .allow, "subframes are not hijacked")
        XCTAssertEqual(NavigationPolicy.decide(url: URL(string: "mailto:a@b.c"), server: server, isMainFrame: true), .openExternally)
    }

    func testOddSchemesAreRefused() {
        for s in ["file:///etc/passwd", "javascript:alert(1)", "ssh://host", "x-apple.systempreferences:"] {
            XCTAssertEqual(NavigationPolicy.decide(url: URL(string: s), server: server, isMainFrame: true), .cancel, s)
        }
        XCTAssertEqual(NavigationPolicy.decide(url: nil, server: server, isMainFrame: true), .cancel)
        XCTAssertEqual(NavigationPolicy.decide(url: URL(string: "blob:https://host.example:30151/abc"), server: server, isMainFrame: true), .allow)
    }
}

final class CertificateTrustTests: XCTestCase {
    func testFingerprintsAreStableHexAndReadable() {
        let fp = CertFingerprint.sha256Hex(of: Data("veyron".utf8))
        XCTAssertEqual(fp.count, 64)
        XCTAssertEqual(fp, fp.lowercased())
        XCTAssertEqual(fp, CertFingerprint.sha256Hex(of: Data("veyron".utf8)))
        XCTAssertNotEqual(fp, CertFingerprint.sha256Hex(of: Data("veyroN".utf8)))
        XCTAssertEqual(CertFingerprint.display("abcdef01"), "AB:CD:EF:01")
    }

    func testTrustOnFirstUseThenPinned() {
        XCTAssertEqual(CertificateTrust.evaluate(presented: "aa", pinned: nil, systemTrusted: false), .askToTrust(fingerprint: "aa"))
        XCTAssertEqual(CertificateTrust.evaluate(presented: "aa", pinned: "aa", systemTrusted: false), .accept)
    }

    func testAChangedCertificateIsNeverSilentlyAccepted() {
        XCTAssertEqual(
            CertificateTrust.evaluate(presented: "bb", pinned: "aa", systemTrusted: false),
            .certificateChanged(old: "aa", new: "bb"))
    }

    func testARealCertificateNeedsNoPin() {
        XCTAssertEqual(CertificateTrust.evaluate(presented: "aa", pinned: nil, systemTrusted: true), .accept)
        XCTAssertEqual(CertificateTrust.evaluate(presented: "bb", pinned: "aa", systemTrusted: true), .accept)
    }

    func testPinStoreRoundTripsAndForgets() {
        let suite = UserDefaults(suiteName: "veyron.tests.\(UUID().uuidString)")!
        let store = DefaultsPinStore(defaults: suite)
        XCTAssertNil(store.pinned(for: "Host.Example"))
        store.pin("aa", for: "Host.Example")
        XCTAssertEqual(store.pinned(for: "host.example"), "aa", "hosts compare case-insensitively")
        store.forget("HOST.example")
        XCTAssertNil(store.pinned(for: "host.example"))
    }
}

final class MachineAPITests: XCTestCase {
    let origin = URL(string: "https://host.example:30151")!

    func testRequestsUseTheServersRoutes() {
        let list = MachineAPI.listRequest(origin, token: "t")
        XCTAssertEqual(list.url?.absoluteString, "https://host.example:30151/api/v1/vms?namespace=all")
        XCTAssertEqual(list.value(forHTTPHeaderField: "X-API-Key"), "t")
        let stop = MachineAPI.powerRequest(origin, .stop, namespace: "shop", name: "web-01", token: "t")
        XCTAssertEqual(stop.url?.absoluteString, "https://host.example:30151/api/v1/vms/shop/web-01/stop")
        XCTAssertEqual(stop.httpMethod, "POST")
        let odd = MachineAPI.detailRequest(origin, namespace: "a/b", name: "..?x", token: "t")
        XCTAssertEqual(odd.url?.absoluteString, "https://host.example:30151/api/v1/vms/a%2Fb/%2E%2E%3Fx")
    }

    func testDecodesAListAndADetail() throws {
        let info = #"{"name":"web-01","namespace":"shop","status":"Running","cpu":"2","memory":"4Gi","age":"1d","ready":true,"disk":"N/A","ip":"","node":"n1","veyron_managed":false,"power_operation":{"operation":"restart","phase":"stopping"}}"#
        let list = try MachineAPI.decodeList(Data(#"{"status":200,"success":true,"data":[\#(info)]}"#.utf8))
        XCTAssertEqual(list.map(\.id), ["shop/web-01"])
        XCTAssertEqual(list[0].power_operation?.phase, "stopping")
        let detail = try MachineAPI.decodeDetail(Data(#"{"data":{"info":\#(info),"status":{"conditions":[{"type":"Ready","status":"True"}]}}}"#.utf8))
        XCTAssertEqual(detail.conditions, [MachineCondition(type: "Ready", status: "True")])
        XCTAssertThrowsError(try MachineAPI.decodeList(Data("<html>".utf8)))
    }

    func testErrorsAreReadable() {
        XCTAssertNoThrow(try MachineAPI.check(status: 200, body: Data()))
        XCTAssertThrowsError(try MachineAPI.check(status: 401, body: Data())) { XCTAssertEqual($0 as? MachineAPIError, .signedOut) }
        for body in [#"{"error":{"code":"STOP_FAILED","message":"no"}}"#, #"{"error":"FORBIDDEN","message":"no"}"#] {
            XCTAssertThrowsError(try MachineAPI.check(status: 403, body: Data(body.utf8))) {
                XCTAssertEqual($0 as? MachineAPIError, .server(status: 403, message: "no"))
            }
        }
    }

    func testPowerButtonsFollowTheConsolesRules() {
        var m = Machine(name: "a", namespace: "b", status: "Running", cpu: "1", memory: "1Gi", age: "1d", disk: "", ip: "", node: "")
        let expected: [(String, Bool, Bool)] = [("Running", false, true), ("Paused", false, true), ("Stopped", true, false),
                                                ("Pending", false, false), ("Stopping", false, false), ("Failed", true, true)]
        for (status, start, stop) in expected {
            m.status = status
            XCTAssertEqual(PowerAction.start.isAvailable(for: m), start, status)
            XCTAssertEqual(PowerAction.stop.isAvailable(for: m), stop, status)
        }
        m.status = "Stopped"
        m.power_operation = .init(operation: "restart", phase: "stopping")
        XCTAssertFalse(PowerAction.start.isAvailable(for: m))
        XCTAssertTrue(PowerAction.stop.isAvailable(for: m))
    }
}

final class DemoFleetTests: XCTestCase {
    func testSampleAddressesAreDocumentationAddresses() {
        for m in DemoFleet().machines where !m.ip.isEmpty {
            XCTAssertTrue(["192.0.2.", "198.51.100.", "203.0.113."].contains { m.ip.hasPrefix($0) }, m.ip)
        }
    }

    func testStartAndStopOnlyChangeTheSample() {
        var fleet = DemoFleet()
        fleet.apply(.start, id: "lab/pebble-build")
        XCTAssertEqual(fleet.detail(id: "lab/pebble-build")?.info.status, "Running")
        fleet.apply(.stop, id: "lab/pebble-build")
        XCTAssertEqual(fleet.detail(id: "lab/pebble-build")?.info.status, "Stopped")
        XCTAssertEqual(DemoFleet().machines.first { $0.name == "pebble-build" }?.status, "Stopped")
    }
}

final class DownloadStagingTests: XCTestCase {
    func testAnExistingFileIsReplacedOnlyWhenTheDownloadFinished() throws {
        let fm = FileManager.default
        let dir = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: dir) }
        let target = dir.appendingPathComponent("disk.img")

        let fresh = try DownloadStaging(target: target)
        XCTAssertEqual(fresh.destination, target)

        try Data("old".utf8).write(to: target)
        let failed = try DownloadStaging(target: target)
        XCTAssertNotEqual(failed.destination, target)
        XCTAssertFalse(fm.fileExists(atPath: failed.destination.path))
        try Data("half".utf8).write(to: failed.destination)
        failed.discard()
        XCTAssertEqual(try Data(contentsOf: target), Data("old".utf8))

        let done = try DownloadStaging(target: target)
        try Data("new".utf8).write(to: done.destination)
        try done.commit()
        XCTAssertEqual(try Data(contentsOf: target), Data("new".utf8))
    }
}

final class FleetTests: XCTestCase {
    private let machines = DemoFleet().machines

    func testRestartPauseAndResumeFollowTheStatus() {
        var m = machines[0]
        XCTAssertTrue(PowerAction.restart.isAvailable(for: m))
        XCTAssertTrue(PowerAction.pause.isAvailable(for: m))
        XCTAssertFalse(PowerAction.unpause.isAvailable(for: m))
        m.status = "Paused"
        XCTAssertTrue(PowerAction.unpause.isAvailable(for: m))
        XCTAssertFalse(PowerAction.restart.isAvailable(for: m))
        m.status = "Failed"
        XCTAssertEqual(PowerAction.allCases.filter { $0.isAvailable(for: m) }, [.start, .stop])
    }

    func testDemoFollowsThePowerActions() {
        var fleet = DemoFleet()
        let id = fleet.machines[0].id
        fleet.apply(.pause, id: id)
        XCTAssertEqual(fleet.machines[0].status, "Paused")
        fleet.apply(.unpause, id: id)
        XCTAssertEqual(fleet.machines[0].status, "Running")
    }

    func testPinnedComeFirstAndFiltersApply() {
        let shown = Fleet.shown(machines, filter: .all, search: "", pinned: ["lab/pebble-build"])
        XCTAssertEqual(shown.first?.name, "pebble-build")
        XCTAssertEqual(shown.count, machines.count)
        XCTAssertEqual(Fleet.shown(machines, filter: .problems, search: "", pinned: []).map(\.name), ["tundra-import"])
        XCTAssertEqual(Fleet.shown(machines, filter: .stopped, search: "", pinned: []).map(\.name), ["pebble-build"])
    }

    func testOnlyNewProblemsAreAnnounced() {
        XCTAssertTrue(Fleet.newProblems(before: nil, now: machines).isEmpty)
        XCTAssertTrue(Fleet.newProblems(before: machines, now: machines).isEmpty)
        var broken = machines
        broken[0].status = "Failed"
        XCTAssertEqual(Fleet.newProblems(before: machines, now: broken).map(\.name), ["orchard-web-01"])
    }

    func testSSHCommandOnlyForAnAddress() {
        var m = machines[0]
        XCTAssertEqual(Fleet.sshCommand(m), "ssh 192.0.2.21")
        m.ip = "1.2.3.4; rm -rf ~"
        XCTAssertNil(Fleet.sshCommand(m))
        m.ip = ""
        XCTAssertNil(Fleet.sshCommand(m))
    }

    func testEventsDecode() throws {
        let body = #"{"data":[{"type":"Warning","reason":"BackOff","message":"m","namespace":"a","involved_object":"Machine/x","timestamp":"2026-01-01T00:00:00Z"}]}"#
        let events = try MachineAPI.decodeEvents(Data(body.utf8))
        XCTAssertEqual(events.first?.isWarning, true)
    }
}
