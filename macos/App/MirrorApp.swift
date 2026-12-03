import AppKit
import Darwin
import FileProvider
import SwiftUI

@main
struct MirrorApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    init() {
        if CommandLine.arguments.dropFirst().first == "--qa" {
            NSApplication.shared.setActivationPolicy(.prohibited)
        }
    }

    var body: some Scene {
        WindowGroup("Magic Mirror") {
            MirrorView()
        }
        .defaultSize(width: 560, height: 460)
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    private var refresher: Task<Void, Never>?

    @objc func addToMagicMirror(_ pboard: NSPasteboard, userData: String?, error: AutoreleasingUnsafeMutablePointer<NSString>) {
        guard let urls = pboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL],
              let folder = urls.first else {
            return
        }
        NotificationCenter.default.post(name: .magicMirrorServiceFolderSelected, object: folder)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.servicesProvider = self
        let args = Array(CommandLine.arguments.dropFirst())
        if args.first == "--qa" {
            Task { @MainActor in
                do {
                    try await DomainOperations.runCommand(Array(args.dropFirst()))
                    exit(0)
                } catch {
                    FileHandle.standardError.write(Data("\(error as NSError)\n".utf8))
                    exit(1)
                }
            }
            return
        }
        refresher = Task {
            while !Task.isCancelled {
                for domain in (try? await NSFileProviderManager.domains()) ?? [] {
                    try? await NSFileProviderManager(for: domain)?.signalEnumerator(for: .workingSet)
                }
                try? await Task.sleep(for: .seconds(3))
            }
        }
    }
}

extension Notification.Name {
    static let magicMirrorServiceFolderSelected = Notification.Name("art.arcane.magicmirror.serviceFolderSelected")
}

struct DomainSummary {
    let sequence: UInt64
    let projectedCount: Int
    let pins: [String]
    let conflicts: [String]
    let pendingProtection: [String]
}

struct MirrorView: View {
    @State private var source: URL?
    @State private var server = "http://127.0.0.1:8100"
    @State private var repoId = "default"
    @State private var token = ""
    @State private var writable = false
    @State private var status = "Run the Rust CLI or Tauri tray app on your folder, then connect its collection here."
    @State private var lastError: String?
    @State private var domains: [NSFileProviderDomain] = []
    @State private var selected: NSFileProviderDomainIdentifier?
    @State private var path = ""
    @State private var summary: DomainSummary?

    private var domain: NSFileProviderDomain? { domains.first(where: { $0.identifier == selected }) }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Magic Mirror").font(.largeTitle.bold())
                Text("Read-only Finder view for a protected collection. Edit files in the CLI agent's working folder.")
                    .foregroundStyle(.secondary)
                GroupBox("Connect Existing Collection") {
                    Form {
                        LabeledContent("Folder label (already enrolled)") {
                            Button(source?.lastPathComponent ?? "Choose folder…", action: chooseSource)
                        }
                        TextField("Coordinator (loopback, LAN, or HTTPS)", text: $server)
                        TextField("Repository ID", text: $repoId)
                        SecureField("Device token", text: $token)
                        Toggle("Writable Finder domain (experimental)", isOn: $writable)
                        Button("Add Finder domain", action: addDomain).disabled(source == nil || token.isEmpty)
                    }
                    .padding(6)
                }
                GroupBox("Active Domain & Folder Modes") {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Picker("Domain", selection: $selected) {
                                Text("Select a domain").tag(NSFileProviderDomainIdentifier?.none)
                                ForEach(domains, id: \.identifier) { domain in
                                    Text(domain.displayName).tag(Optional(domain.identifier))
                                }
                            }
                            Button("Refresh") { perform { await refreshSummary() } }.disabled(domain == nil)
                            Button("Show in Finder") {
                                perform {
                                    guard let domain, let manager = NSFileProviderManager(for: domain) else { return }
                                    let url = try await manager.getUserVisibleURL(for: .rootContainer)
                                    NSWorkspace.shared.activateFileViewerSelecting([url])
                                }
                            }.disabled(domain == nil)
                        }
                        TextField("Folder or file path (blank = entire collection for Keep Downloaded)", text: $path)
                        HStack {
                            Button("Keep Downloaded") {
                                perform {
                                    if let domain {
                                        try await DomainOperations.setPinned(domain: domain, path: path, enabled: true)
                                        await refreshSummary()
                                    }
                                }
                            }
                            Button("Unpin") {
                                perform {
                                    if let domain {
                                        try await DomainOperations.setPinned(domain: domain, path: path, enabled: false)
                                        await refreshSummary()
                                    }
                                }
                            }
                            Button("Remove Download") {
                                perform {
                                    if let domain {
                                        try await DomainOperations.evict(domain: domain, path: path)
                                        await refreshSummary()
                                    }
                                }
                            }.disabled(path.isEmpty)
                        }.disabled(domain == nil)

                        if let summary {
                            Divider()
                            Text("Sequence \(summary.sequence) · \(summary.projectedCount) protected files in Finder · Default mode: On-Demand")
                                .font(.callout)
                                .foregroundStyle(.secondary)

                            Text("Kept Downloaded (Pinned)").font(.headline)
                            if summary.pins.isEmpty {
                                Text("None (all items download on demand)").foregroundStyle(.secondary)
                            } else {
                                ForEach(summary.pins, id: \.self) { pin in
                                    HStack {
                                        Text(pin.isEmpty ? "Entire collection" : pin).font(.body.monospaced())
                                        Spacer()
                                        Button("Unpin") {
                                            perform {
                                                if let domain {
                                                    try await DomainOperations.setPinned(domain: domain, path: pin, enabled: false)
                                                    await refreshSummary()
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            Text("Pending / Unprotected Revisions (\(summary.pendingProtection.count))").font(.headline)
                            if summary.pendingProtection.isEmpty {
                                Text("All current files are protected by an external provider.").foregroundStyle(.secondary)
                            } else {
                                Text("Not yet exposed or offloadable in Finder until external cloud protection succeeds:")
                                    .font(.caption).foregroundStyle(.secondary)
                                ForEach(summary.pendingProtection, id: \.self) { item in
                                    Text(item).font(.body.monospaced()).foregroundStyle(.orange)
                                }
                            }

                            Text("Conflicts (\(summary.conflicts.count))").font(.headline)
                            if summary.conflicts.isEmpty {
                                Text("No conflict copies.").foregroundStyle(.secondary)
                            } else {
                                ForEach(summary.conflicts, id: \.self) { item in
                                    Text(item).font(.body.monospaced()).foregroundStyle(.red)
                                }
                            }
                        }
                    }
                    .padding(6)
                }
                if let lastError {
                    GroupBox("Last Error / Offload Failure Reason") {
                        Text(lastError)
                            .foregroundStyle(.red)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(4)
                    }
                }
                Text(status).foregroundStyle(.secondary).textSelection(.enabled)
            }
            .padding(20)
        }
        .task { await refresh() }
        .onReceive(NotificationCenter.default.publisher(for: .magicMirrorServiceFolderSelected)) { note in
            if let folder = note.object as? URL {
                source = folder
                status = "Selected folder from Finder Services: \(folder.lastPathComponent). Enter coordinator details to connect."
            }
        }
        .onChange(of: selected) { _, _ in
            Task { await refreshSummary() }
        }
    }

    private func chooseSource() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        if panel.runModal() == .OK { source = panel.url }
    }

    private func addDomain() {
        guard let source else { return }
        perform {
            let connection = Connection(server: server, token: token, repoId: repoId, writable: writable)
            let catalog = try await connection.catalog()
            let id = NSFileProviderDomainIdentifier(UUID().uuidString)
            try await DomainOperations.register(domainID: id, label: "Mirror: " + source.lastPathComponent, connection: connection)
            await refresh()
            selected = id
            await refreshSummary()
            let conflicts = catalog.entries.values.filter { $0.conflict == true }.count
            status = "In Finder, choose Magic Mirror under Locations and click Enable if prompted. \(conflicts) conflict versions. Edit in the CLI agent's working folder."
        }
    }

    private func refresh() async {
        domains = (try? await NSFileProviderManager.domains()) ?? []
        if selected == nil { selected = domains.first?.identifier }
        await refreshSummary()
    }

    private func refreshSummary() async {
        guard let domain else {
            summary = nil
            return
        }
        do {
            let connection = try Connection.load(for: domain.identifier)
            let projection = try await connection.catalog()
            let head = try await connection.snapshot()
            let projectedFiles = projection.entries.filter { $0.value.manifest != nil }
            let conflicts = head.entries.compactMap { path, record in
                (record.conflict == true && record.manifest != nil) ? path : nil
            }.sorted()
            let pending = head.entries.compactMap { path, record -> String? in
                guard record.manifest != nil else { return nil }
                return projection.entries[path]?.revision == record.revision ? nil : path
            }.sorted()
            summary = DomainSummary(
                sequence: head.sequence,
                projectedCount: projectedFiles.count,
                pins: connection.pins.sorted(),
                conflicts: conflicts,
                pendingProtection: pending
            )
        } catch {
            lastError = error.localizedDescription
        }
    }

    private func perform(_ operation: @escaping @MainActor () async throws -> Void) {
        Task { @MainActor in
            status = "Working…"
            lastError = nil
            do {
                try await operation()
                if status == "Working…" { status = "Done." }
            } catch {
                lastError = error.localizedDescription
                status = "Operation failed. See error details above."
            }
        }
    }
}
