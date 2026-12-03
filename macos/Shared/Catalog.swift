import CryptoKit
import FileProvider
import Foundation
import UniformTypeIdentifiers

struct Connection: Codable {
    let server: String
    let token: String
    var pins: Set<String> = []

    init(server: String, token: String, pins: Set<String> = []) {
        self.server = server
        self.token = token
        self.pins = pins
    }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        server = try fields.decode(String.self, forKey: .server)
        token = try fields.decode(String.self, forKey: .token)
        pins = try fields.decodeIfPresent(Set<String>.self, forKey: .pins) ?? []
    }

    private static func configURL(for domain: NSFileProviderDomainIdentifier) throws -> URL {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "MirrorGroup") as? String,
              let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group),
              UUID(uuidString: domain.rawValue) != nil else {
            throw CocoaError(.fileNoSuchFile)
        }
        return container.appendingPathComponent("connection-\(domain.rawValue).json")
    }

    static func load(for domain: NSFileProviderDomainIdentifier) throws -> Self {
        try JSONDecoder().decode(Self.self, from: Data(contentsOf: configURL(for: domain)))
    }

    func save(for domain: NSFileProviderDomainIdentifier) throws {
        let url = try Self.configURL(for: domain)
        try JSONEncoder().encode(self).write(to: url, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }

    static func remove(for domain: NSFileProviderDomainIdentifier) {
        if let url = try? configURL(for: domain) { try? FileManager.default.removeItem(at: url) }
    }

    func request(_ route: String, queryItems: [URLQueryItem] = []) throws -> URLRequest {
        guard var base = URLComponents(string: server), base.scheme == "http", base.host == "127.0.0.1",
              base.port != nil, base.path.isEmpty, base.user == nil, base.fragment == nil, base.query == nil,
              token.count >= 32 else {
            throw CocoaError(.fileReadInvalidFileName)
        }
        base.path = route
        if !queryItems.isEmpty {
            base.queryItems = queryItems
        }
        guard let url = base.url else {
            throw CocoaError(.fileReadInvalidFileName)
        }
        var request = URLRequest(url: url, timeoutInterval: 25)
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        return request
    }

    func catalog() async throws -> Catalog {
        let (data, response) = try await URLSession.shared.data(for: request("/v1/projection"))
        try requireSuccess(response, body: data)
        return try JSONDecoder().decode(Catalog.self, from: data)
    }

    func snapshot() async throws -> Catalog {
        let (data, response) = try await URLSession.shared.data(for: request("/v1/snapshot"))
        try requireSuccess(response, body: data)
        return try JSONDecoder().decode(Catalog.self, from: data)
    }

    func download(revision: String, manifest: Manifest, to target: URL) async throws {
        guard isDigest(revision) else { throw CocoaError(.fileReadCorruptFile) }
        let (file, response) = try await URLSession.shared.download(for: request("/v1/files/" + revision))
        defer { try? FileManager.default.removeItem(at: file) }
        try requireSuccess(response)
        let contents = try FileHandle(forReadingFrom: file)
        defer { try? contents.close() }
        guard try manifest.matches(contents) else { throw CocoaError(.fileReadCorruptFile) }
        try FileManager.default.moveItem(at: file, to: target)
        try FileManager.default.setAttributes([.posixPermissions: manifest.mode], ofItemAtPath: target.path)
    }

    func verifyProtection(revision: String) async throws {
        guard isDigest(revision) else { throw CocoaError(.fileReadCorruptFile) }
        let (data, response) = try await URLSession.shared.data(for: request("/v1/protection/" + revision))
        try requireSuccess(response, body: data)
    }

    func verifyProtectionByContent(path: String, digest: String, size: Int) async throws {
        guard isDigest(digest), size >= 0 else { throw CocoaError(.fileReadCorruptFile) }
        let query = [
            URLQueryItem(name: "path", value: path),
            URLQueryItem(name: "digest", value: digest),
            URLQueryItem(name: "size", value: String(size)),
        ]
        let (data, response) = try await URLSession.shared.data(for: request("/v1/protection-match", queryItems: query))
        try requireSuccess(response, body: data)
    }

    private func requireSuccess(_ response: URLResponse, body: Data? = nil) throws {
        guard let http = response as? HTTPURLResponse else {
            throw NSFileProviderError(.serverUnreachable)
        }
        guard http.statusCode == 200 else {
            let reason = body.flatMap { String(data: $0, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) }
            let description = (reason?.isEmpty == false)
                ? "Coordinator rejected request (HTTP \(http.statusCode)): \(reason!)"
                : "Coordinator returned HTTP \(http.statusCode)."
            throw NSError(domain: NSFileProviderErrorDomain,
                          code: NSFileProviderError.serverUnreachable.rawValue,
                          userInfo: [NSLocalizedDescriptionKey: description])
        }
    }
}

struct Manifest: Decodable {
    let digest: String
    let size: Int
    let mode: Int

    static func hash(_ contents: FileHandle) throws -> (digest: String, size: Int) {
        var hasher = SHA256()
        var count = 0
        while let data = try contents.read(upToCount: 256 * 1024), !data.isEmpty {
            count += data.count
            hasher.update(data: data)
        }
        return (hasher.finalize().map { String(format: "%02x", $0) }.joined(), count)
    }

    func matches(_ contents: FileHandle) throws -> Bool {
        var hasher = SHA256()
        var count = 0
        while let data = try contents.read(upToCount: 256 * 1024), !data.isEmpty {
            count += data.count
            if count > size { return false }
            hasher.update(data: data)
        }
        return count == size && hasher.finalize().map { String(format: "%02x", $0) }.joined() == digest
    }
}

struct FileRecord: Decodable {
    let revision: String
    let manifest: Manifest?
    let conflict: Bool?
}

struct Catalog: Decodable {
    let sequence: UInt64
    let entries: [String: FileRecord]

    var anchor: NSFileProviderSyncAnchor { NSFileProviderSyncAnchor(Data(String(sequence).utf8)) }

    var folderPaths: Set<String> {
        ancestors(of: entries.compactMap { $0.value.manifest == nil ? nil : $0.key })
    }

    var deletedPaths: Set<String> {
        let tombstones = entries.compactMap { $0.value.manifest == nil ? $0.key : nil }
        let liveFiles = entries.compactMap { $0.value.manifest != nil ? $0.key : nil }
        return ancestors(of: tombstones).union(tombstones).subtracting(folderPaths).subtracting(liveFiles)
    }

    private func ancestors(of names: [String]) -> Set<String> {
        var paths: Set<String> = [""]
        for name in names {
            var parent = parentPath(name)
            while !parent.isEmpty {
                paths.insert(parent)
                parent = parentPath(parent)
            }
        }
        return paths
    }

    func item(at path: String, pins: Set<String>) throws -> MirrorItem {
        if let record = entries[path], record.manifest != nil {
            return MirrorItem(path: path, record: record, pins: pins)
        }
        if folderPaths.contains(path) {
            return MirrorItem(path: path, record: nil, pins: pins)
        }
        throw NSFileProviderError(.noSuchItem)
    }

    func items(in container: NSFileProviderItemIdentifier, pins: Set<String>) -> [MirrorItem] {
        let all = container == .workingSet
        let parent = mirrorPath(container)
        let folders = folderPaths.filter { !$0.isEmpty && (all || parentPath($0) == parent) }
        return folders.map { MirrorItem(path: $0, record: nil, pins: pins) }
            + entries.compactMap { path, record in
                guard record.manifest != nil, all || parentPath(path) == parent else { return nil }
                return MirrorItem(path: path, record: record, pins: pins)
            }
    }
}

func isDigest(_ value: String) -> Bool {
    value.utf8.count == 64 && value.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
}

func parentPath(_ name: String) -> String {
    guard let slash = name.lastIndex(of: "/") else { return "" }
    return String(name[..<slash])
}

func mirrorID(_ path: String) -> NSFileProviderItemIdentifier {
    path.isEmpty ? .rootContainer : NSFileProviderItemIdentifier("item/" + path)
}

func mirrorPath(_ identifier: NSFileProviderItemIdentifier) -> String? {
    if identifier == .rootContainer { return "" }
    guard identifier.rawValue.hasPrefix("item/") else { return nil }
    return String(identifier.rawValue.dropFirst("item/".count))
}

final class MirrorItem: NSObject, NSFileProviderItem {
    let path: String
    let record: FileRecord?
    let pins: Set<String>

    init(path: String, record: FileRecord?, pins: Set<String>) {
        self.path = path
        self.record = record
        self.pins = pins
    }

    var itemIdentifier: NSFileProviderItemIdentifier { mirrorID(path) }
    var parentItemIdentifier: NSFileProviderItemIdentifier { mirrorID(parentPath(path)) }
    var filename: String { path.split(separator: "/").last.map(String.init) ?? "Magic Mirror" }
    var contentType: UTType {
        guard record != nil else { return .folder }
        return UTType(filenameExtension: (filename as NSString).pathExtension) ?? .data
    }
    var capabilities: NSFileProviderItemCapabilities {
        record == nil ? [.allowsReading, .allowsContentEnumerating] : [.allowsReading]
    }
    var documentSize: NSNumber? { record?.manifest.map { NSNumber(value: $0.size) } }
    var isUploaded: Bool { true }
    var isUploading: Bool { false }
    var itemVersion: NSFileProviderItemVersion {
        let content = Data((record?.revision ?? "directory").utf8)
        return NSFileProviderItemVersion(contentVersion: content,
                                         metadataVersion: Data(SHA256.hash(data: content + Data([isPinned ? 1 : 0]))))
    }
    var isPinned: Bool { record?.conflict == true || pins.contains(where: { $0.isEmpty || path == $0 || path.hasPrefix($0 + "/") }) }
    var contentPolicy: NSFileProviderContentPolicy { isPinned ? .downloadEagerlyAndKeepDownloaded : .downloadLazily }
}
