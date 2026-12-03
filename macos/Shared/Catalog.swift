import CryptoKit
import FileProvider
import Foundation
import UniformTypeIdentifiers

struct Connection: Codable {
    let server: String
    let token: String
    var pins: Set<String> = []
    var repoId: String = "default"
    var writable: Bool = false

    init(server: String, token: String, pins: Set<String> = [], repoId: String = "default", writable: Bool = false) {
        self.server = server
        self.token = token
        self.pins = pins
        self.repoId = repoId.isEmpty ? "default" : repoId
        self.writable = writable
    }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        server = try fields.decode(String.self, forKey: .server)
        token = try fields.decode(String.self, forKey: .token)
        pins = try fields.decodeIfPresent(Set<String>.self, forKey: .pins) ?? []
        let decodedRepo = try fields.decodeIfPresent(String.self, forKey: .repoId) ?? "default"
        repoId = decodedRepo.isEmpty ? "default" : decodedRepo
        writable = try fields.decodeIfPresent(Bool.self, forKey: .writable) ?? false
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

    func repoRoute(_ suffix: String) -> String {
        if repoId.isEmpty || repoId == "default" {
            return "/v1/" + suffix
        }
        return "/v1/repos/\(repoId)/" + suffix
    }

    func request(_ route: String, method: String = "GET", queryItems: [URLQueryItem] = []) throws -> URLRequest {
        let trimmed = server.hasSuffix("/") ? String(server.dropLast()) : server
        guard var base = URLComponents(string: trimmed),
              let scheme = base.scheme, (scheme == "http" || scheme == "https"),
              let host = base.host, !host.isEmpty,
              (scheme == "https" || base.port != nil),
              base.path.isEmpty, base.user == nil, base.fragment == nil, base.query == nil,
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
        request.httpMethod = method
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        return request
    }

    func catalog() async throws -> Catalog {
        let (data, response) = try await URLSession.shared.data(for: request(repoRoute("projection")))
        try requireSuccess(response, body: data)
        return try JSONDecoder().decode(Catalog.self, from: data)
    }

    func snapshot() async throws -> Catalog {
        let (data, response) = try await URLSession.shared.data(for: request(repoRoute("snapshot")))
        try requireSuccess(response, body: data)
        return try JSONDecoder().decode(Catalog.self, from: data)
    }

    func download(revision: String, manifest: Manifest, to target: URL) async throws {
        guard isDigest(revision) else { throw CocoaError(.fileReadCorruptFile) }
        let (file, response) = try await URLSession.shared.download(for: request(repoRoute("files/" + revision)))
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
        let (data, response) = try await URLSession.shared.data(for: request(repoRoute("protection/" + revision)))
        try requireSuccess(response, body: data)
    }

    func verifyProtectionByContent(path: String, digest: String, size: Int) async throws {
        guard isDigest(digest), size >= 0 else { throw CocoaError(.fileReadCorruptFile) }
        let query = [
            URLQueryItem(name: "path", value: path),
            URLQueryItem(name: "digest", value: digest),
            URLQueryItem(name: "size", value: String(size)),
        ]
        let (data, response) = try await URLSession.shared.data(for: request(repoRoute("protection-match"), queryItems: query))
        try requireSuccess(response, body: data)
    }

    func uploadAndCommit(path: String, baseRevision: String, fileURL: URL, mode: Int = 0o644) async throws -> FileRecord {
        let handle = try FileHandle(forReadingFrom: fileURL)
        defer { try? handle.close() }

        let chunkSize = 4 * 1024 * 1024
        var fullHash = SHA256()
        var totalSize = 0
        var chunks: [UploadChunk] = []

        while let data = try handle.read(upToCount: chunkSize), !data.isEmpty {
            let chunkDigest = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
            var uploadReq = try request("/v1/repos/\(repoId)/chunks/\(chunkDigest)", method: "POST")
            uploadReq.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
            uploadReq.httpBody = data
            let (respData, response) = try await URLSession.shared.data(for: uploadReq)
            try requireSuccess(response, body: respData, allowNoContent: true)
            fullHash.update(data: data)
            totalSize += data.count
            chunks.append(UploadChunk(digest: chunkDigest, size: data.count))
        }

        let fileDigest = fullHash.finalize().map { String(format: "%02x", $0) }.joined()
        let manifest = UploadManifest(digest: fileDigest, size: totalSize, mode: mode & 0o777, chunks: chunks)
        let proposal = UploadProposal(
            id: randomHexID(),
            changes: [UploadChange(path: path, base: baseRevision, manifest: manifest)]
        )
        return try await commitProposal(proposal)
    }

    func commitDelete(path: String, baseRevision: String) async throws {
        let proposal = UploadProposal(
            id: randomHexID(),
            changes: [UploadChange(path: path, base: baseRevision, manifest: nil)]
        )
        _ = try await commitProposal(proposal)
    }

    private func commitProposal(_ proposal: UploadProposal) async throws -> FileRecord {
        var req = try request(repoRoute("commit"), method: "POST")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try JSONEncoder().encode(proposal)
        let (data, response) = try await URLSession.shared.data(for: req)
        try requireSuccess(response, body: data)
        let receipt = try JSONDecoder().decode(CommitReceipt.self, from: data)
        guard let first = receipt.result.first else {
            throw NSFileProviderError(.serverUnreachable)
        }
        return first
    }

    private func requireSuccess(_ response: URLResponse, body: Data? = nil, allowNoContent: Bool = false) throws {
        guard let http = response as? HTTPURLResponse else {
            throw NSFileProviderError(.serverUnreachable)
        }
        let ok = http.statusCode == 200 || (allowNoContent && http.statusCode == 204)
        guard ok else {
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

private struct UploadChunk: Encodable {
    let digest: String
    let size: Int
}

private struct UploadManifest: Encodable {
    let digest: String
    let size: Int
    let mode: Int
    let chunks: [UploadChunk]
}

private struct UploadChange: Encodable {
    let path: String
    let base: String
    let manifest: UploadManifest?
}

private struct UploadProposal: Encodable {
    let id: String
    let changes: [UploadChange]
}

private struct CommitReceipt: Decodable {
    let result: [FileRecord]
}

private func randomHexID() -> String {
    let data = Data((0..<32).map { _ in UInt8.random(in: 0...255) })
    return data.map { String(format: "%02x", $0) }.joined()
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

    func item(at path: String, pins: Set<String>, writable: Bool = false) throws -> MirrorItem {
        if let record = entries[path], record.manifest != nil {
            return MirrorItem(path: path, record: record, pins: pins, writable: writable)
        }
        if folderPaths.contains(path) {
            return MirrorItem(path: path, record: nil, pins: pins, writable: writable)
        }
        throw NSFileProviderError(.noSuchItem)
    }

    func items(in container: NSFileProviderItemIdentifier, pins: Set<String>, writable: Bool = false) -> [MirrorItem] {
        let all = container == .workingSet
        let parent = mirrorPath(container)
        let folders = folderPaths.filter { !$0.isEmpty && (all || parentPath($0) == parent) }
        return folders.map { MirrorItem(path: $0, record: nil, pins: pins, writable: writable) }
            + entries.compactMap { path, record in
                guard record.manifest != nil, all || parentPath(path) == parent else { return nil }
                return MirrorItem(path: path, record: record, pins: pins, writable: writable)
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
    let writable: Bool

    init(path: String, record: FileRecord?, pins: Set<String>, writable: Bool = false) {
        self.path = path
        self.record = record
        self.pins = pins
        self.writable = writable
    }

    var itemIdentifier: NSFileProviderItemIdentifier { mirrorID(path) }
    var parentItemIdentifier: NSFileProviderItemIdentifier { mirrorID(parentPath(path)) }
    var filename: String { path.split(separator: "/").last.map(String.init) ?? "Magic Mirror" }
    var contentType: UTType {
        guard record != nil else { return .folder }
        return UTType(filenameExtension: (filename as NSString).pathExtension) ?? .data
    }
    var capabilities: NSFileProviderItemCapabilities {
        if writable {
            return record == nil
                ? [.allowsReading, .allowsContentEnumerating, .allowsAddingSubItems, .allowsDeleting, .allowsRenaming, .allowsReparenting]
                : [.allowsReading, .allowsWriting, .allowsDeleting, .allowsRenaming, .allowsReparenting]
        }
        return record == nil ? [.allowsReading, .allowsContentEnumerating] : [.allowsReading]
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
