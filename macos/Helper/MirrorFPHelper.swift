import Darwin
import FileProvider
import Foundation

@main
struct MirrorFPHelper {
    static func main() async {
        var args = Array(CommandLine.arguments.dropFirst())
        if args.first == "--qa" {
            args.removeFirst()
        }
        do {
            try await runCommand(args)
            exit(0)
        } catch {
            FileHandle.standardError.write(Data("\(error as NSError)\n".utf8))
            exit(1)
        }
    }

    private static func runCommand(_ args: [String]) async throws {
        guard let command = args.first else {
            throw CocoaError(.fileReadInvalidFileName)
        }
        if command == "domains" {
            let domains = try await NSFileProviderManager.domains()
            for d in domains {
                print("\(d.identifier.rawValue)\t\(d.displayName)")
            }
            return
        }
        guard args.count >= 2 else { throw CocoaError(.fileReadInvalidFileName) }
        let domainID = NSFileProviderDomainIdentifier(args[1])
        guard UUID(uuidString: domainID.rawValue) != nil else { throw CocoaError(.fileReadInvalidFileName) }

        if command == "register", args.count == 4 {
            let data = try args[2] == "-"
                ? FileHandle.standardInput.readToEnd() ?? Data()
                : Data(contentsOf: URL(fileURLWithPath: args[2]))
            let config = try JSONDecoder().decode(Connection.self, from: data)
            _ = try await config.catalog()
            try await register(domainID: domainID, label: args[3], connection: config)
            print(domainID.rawValue)
            return
        }

        guard let domain = try await NSFileProviderManager.domains().first(where: { $0.identifier == domainID }),
              let manager = NSFileProviderManager(for: domain) else {
            throw NSFileProviderError(.noSuchItem)
        }

        switch command {
        case "root":
            print(try await manager.getUserVisibleURL(for: .rootContainer).path)
        case "signal":
            try await manager.signalEnumerator(for: .workingSet)
            try await manager.signalEnumerator(for: .rootContainer)
        case "remove":
            try await NSFileProviderManager.remove(domain)
            Connection.remove(for: domainID)
        case "evict" where args.count == 3:
            try await evict(domain: domain, path: args[2])
        case "pin" where args.count == 3:
            try await setPinned(domain: domain, path: args[2], enabled: true)
        case "unpin" where args.count == 3:
            try await setPinned(domain: domain, path: args[2], enabled: false)
        case "list" where args.count == 3:
            let target = args[2] == "." ? "" : args[2]
            let url = try await manager.getUserVisibleURL(for: mirrorID(target))
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            for name in try FileManager.default.contentsOfDirectory(atPath: url.path).sorted() {
                print(name)
            }
        case "read" where args.count == 3:
            let url = try await manager.getUserVisibleURL(for: mirrorID(args[2]))
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            let file = try FileHandle(forReadingFrom: url)
            defer { try? file.close() }
            let (digest, size) = try Manifest.hash(file)
            print("\(digest) \(size)")
        default:
            throw CocoaError(.fileReadInvalidFileName)
        }
    }

    private static func register(domainID: NSFileProviderDomainIdentifier, label: String, connection: Connection) async throws {
        try connection.save(for: domainID)
        do {
            try await NSFileProviderManager.add(NSFileProviderDomain(identifier: domainID, displayName: label))
        } catch {
            Connection.remove(for: domainID)
            throw error
        }
    }

    private static func setPinned(domain: NSFileProviderDomain, path: String, enabled: Bool) async throws {
        var connection = try Connection.load(for: domain.identifier)
        let catalog = try await connection.catalog()
        _ = try catalog.item(at: path, pins: connection.pins)
        guard let manager = NSFileProviderManager(for: domain) else { throw NSFileProviderError(.noSuchItem) }
        if enabled { connection.pins.insert(path) } else { connection.pins.remove(path) }
        try connection.save(for: domain.identifier)
        try await manager.signalEnumerator(for: .workingSet)
        try await manager.signalEnumerator(for: .rootContainer)
        if !path.isEmpty {
            try await manager.signalEnumerator(for: mirrorID(parentPath(path)))
        }
    }

    private static func evict(domain: NSFileProviderDomain, path: String) async throws {
        let connection = try Connection.load(for: domain.identifier)
        let catalog = try await connection.catalog()
        guard let record = catalog.entries[path], let manifest = record.manifest,
              let manager = NSFileProviderManager(for: domain) else {
            throw NSFileProviderError(.noSuchItem)
        }
        guard !MirrorItem(path: path, record: record, pins: connection.pins).isPinned else {
            throw NSError(domain: "MagicMirror", code: 1, userInfo: [NSLocalizedDescriptionKey: "Item is kept downloaded."])
        }
        let url = try await manager.getUserVisibleURL(for: mirrorID(path))
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        let (digest, size) = try Manifest.hash(file)
        if digest == manifest.digest && size == manifest.size {
            try await connection.verifyProtection(revision: record.revision)
        } else {
            try await connection.verifyProtectionByContent(path: path, digest: digest, size: size)
        }
        try await manager.evictItem(identifier: mirrorID(path))
    }
}
