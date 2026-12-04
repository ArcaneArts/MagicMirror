import Darwin
import FileProvider
import Foundation

enum OffloadError: LocalizedError {
    case keptDownloaded, changed, notMaterialized

    var errorDescription: String? {
        switch self {
        case .keptDownloaded: return "This item is kept downloaded or marked as a conflict."
        case .changed: return "The on-disk copy changed or does not match a protected revision. Kept local."
        case .notMaterialized: return "No downloaded file to remove."
        }
    }
}

private struct MaterializedFile {
    let info: stat
    let digest: String
    let size: Int
}

private func inspectMaterialized(url: URL) throws -> MaterializedFile {
    let scoped = url.startAccessingSecurityScopedResource()
    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
    var before = stat()
    guard lstat(url.path, &before) == 0 else {
        throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
    }
    guard before.st_mode & S_IFMT == S_IFREG, before.st_flags & UInt32(SF_DATALESS) == 0 else {
        throw OffloadError.notMaterialized
    }
    let descriptor = open(url.path, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
    guard descriptor >= 0 else {
        throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
    }
    let file = FileHandle(fileDescriptor: descriptor, closeOnDealloc: true)
    defer { try? file.close() }
    var opened = stat()
    var after = stat()
    guard fstat(descriptor, &opened) == 0, sameMaterialization(before, opened) else {
        throw OffloadError.changed
    }
    let (digest, size) = try Manifest.hash(file)
    guard lstat(url.path, &after) == 0, sameMaterialization(before, after),
          Int64(size) == before.st_size else {
        throw OffloadError.changed
    }
    return MaterializedFile(info: before, digest: digest, size: size)
}

private func sameMaterialization(_ left: stat, _ right: stat) -> Bool {
    left.st_dev == right.st_dev && left.st_ino == right.st_ino && left.st_size == right.st_size &&
    left.st_flags == right.st_flags && left.st_mode == right.st_mode &&
    left.st_mtimespec.tv_sec == right.st_mtimespec.tv_sec &&
    left.st_mtimespec.tv_nsec == right.st_mtimespec.tv_nsec &&
    left.st_ctimespec.tv_sec == right.st_ctimespec.tv_sec &&
    left.st_ctimespec.tv_nsec == right.st_ctimespec.tv_nsec
}

/// Shared host-side File Provider domain management used by both `Magic Mirror` (SwiftUI host)
/// and `mirror-fp-helper` (headless CLI helper embedded in the unified Tauri bundle).
enum DomainOperations {
    static func register(
        domainID: NSFileProviderDomainIdentifier,
        label: String,
        connection: Connection
    ) async throws {
        try connection.save(for: domainID)
        do {
            try await NSFileProviderManager.add(
                NSFileProviderDomain(identifier: domainID, displayName: label)
            )
        } catch {
            Connection.remove(for: domainID)
            throw error
        }
    }

    static func evict(domain: NSFileProviderDomain, path: String) async throws {
        let connection = try Connection.load(for: domain.identifier)
        let catalog = try await connection.catalog()
        guard let record = catalog.entries[path], let manifest = record.manifest,
              let manager = NSFileProviderManager(for: domain) else {
            throw NSFileProviderError(.noSuchItem)
        }
        guard !MirrorItem(path: path, record: record, pins: connection.pins).isPinned else {
            throw OffloadError.keptDownloaded
        }
        let url = try await manager.getUserVisibleURL(for: mirrorID(path))
        let local = try inspectMaterialized(url: url)
        if local.digest == manifest.digest && local.size == manifest.size {
            try await connection.verifyProtection(revision: record.revision)
        } else {
            try await connection.verifyProtectionByContent(
                path: path,
                digest: local.digest,
                size: local.size
            )
        }
        let rechecked = try inspectMaterialized(url: url)
        guard sameMaterialization(local.info, rechecked.info),
              rechecked.digest == local.digest, rechecked.size == local.size else {
            throw OffloadError.changed
        }
        try await manager.evictItem(identifier: mirrorID(path))
    }

    static func setPinned(domain: NSFileProviderDomain, path: String, enabled: Bool) async throws {
        var connection = try Connection.load(for: domain.identifier)
        let catalog = try await connection.catalog()
        _ = try catalog.item(at: path, pins: connection.pins)
        guard let manager = NSFileProviderManager(for: domain) else {
            throw NSFileProviderError(.noSuchItem)
        }
        if enabled { connection.pins.insert(path) } else { connection.pins.remove(path) }
        try connection.save(for: domain.identifier)
        try await manager.signalEnumerator(for: .workingSet)
        try await manager.signalEnumerator(for: .rootContainer)
        if !path.isEmpty {
            try await manager.signalEnumerator(for: mirrorID(parentPath(path)))
        }
    }

    static func runCommand(_ args: [String]) async throws {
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
        if command == "write-bridge" {
            guard let group = Bundle.main.object(forInfoDictionaryKey: "MirrorGroup") as? String,
                  let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group) else {
                throw CocoaError(.fileNoSuchFile)
            }
            let data: Data
            if args.count >= 2 && args[1] != "-" {
                data = try Data(contentsOf: URL(fileURLWithPath: args[1]))
            } else {
                data = try FileHandle.standardInput.readToEnd() ?? Data()
            }
            let target = container.appendingPathComponent("tray-bridge.json")
            try data.write(to: target, options: .atomic)
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: target.path)
            return
        }
        if command == "read-bridge" {
            guard let group = Bundle.main.object(forInfoDictionaryKey: "MirrorGroup") as? String,
                  let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group) else {
                throw CocoaError(.fileNoSuchFile)
            }
            let target = container.appendingPathComponent("tray-bridge.json")
            let data = try Data(contentsOf: target)
            FileHandle.standardOutput.write(data)
            return
        }
        guard args.count >= 2 else { throw CocoaError(.fileReadInvalidFileName) }
        let domainID = NSFileProviderDomainIdentifier(args[1])
        guard UUID(uuidString: domainID.rawValue) != nil else {
            throw CocoaError(.fileReadInvalidFileName)
        }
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
        case "busy-evict" where args.count == 3:
            let url = try await manager.getUserVisibleURL(for: mirrorID(args[2]))
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            let file = try FileHandle(forReadingFrom: url)
            defer { try? file.close() }
            _ = try file.read(upToCount: 1)
            try await evict(domain: domain, path: args[2])
        default:
            throw CocoaError(.fileReadInvalidFileName)
        }
    }
}
