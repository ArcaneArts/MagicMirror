import FileProvider
import Foundation
import os

final class MirrorProvider: NSObject, NSFileProviderReplicatedExtension {
    private let domain: NSFileProviderDomain
    private let log = Logger(subsystem: "art.arcane.magicmirror", category: "provider")

    required init(domain: NSFileProviderDomain) {
        self.domain = domain
        super.init()
    }

    func invalidate() {}

    func item(for identifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest,
              completionHandler: @escaping (NSFileProviderItem?, Error?) -> Void) -> Progress {
        let progress = Progress(totalUnitCount: 1)
        let task = Task {
            do {
                guard let path = mirrorPath(identifier) else { throw NSFileProviderError(.noSuchItem) }
                let connection = try Connection.load(for: domain.identifier)
                if identifier == .rootContainer {
                    completionHandler(MirrorItem(path: "", record: nil, pins: connection.pins, writable: connection.writable), nil)
                } else {
                    let catalog = try await connection.catalog()
                    completionHandler(try catalog.item(at: path, pins: connection.pins, writable: connection.writable), nil)
                }
            } catch {
                log.error("lookup failed: \(error.localizedDescription, privacy: .public)")
                completionHandler(nil, error)
            }
            progress.completedUnitCount = 1
        }
        progress.cancellationHandler = { task.cancel() }
        return progress
    }

    func fetchContents(for identifier: NSFileProviderItemIdentifier, version requestedVersion: NSFileProviderItemVersion?,
                       request: NSFileProviderRequest,
                       completionHandler: @escaping (URL?, NSFileProviderItem?, Error?) -> Void) -> Progress {
        let progress = Progress(totalUnitCount: 1)
        let task = Task {
            var staging: URL?
            do {
                guard let path = mirrorPath(identifier), let manager = NSFileProviderManager(for: domain) else {
                    throw NSFileProviderError(.noSuchItem)
                }
                let connection = try Connection.load(for: domain.identifier)
                let catalog = try await connection.catalog()
                let item = try catalog.item(at: path, pins: connection.pins, writable: connection.writable)
                guard let record = item.record, let manifest = record.manifest else {
                    throw NSFileProviderError(.noSuchItem)
                }
                if let requestedVersion, requestedVersion.contentVersion != item.itemVersion.contentVersion {
                    throw NSFileProviderError(.versionNoLongerAvailable)
                }
                let target = try manager.temporaryDirectoryURL().appendingPathComponent(UUID().uuidString)
                staging = target
                try await connection.download(revision: record.revision, manifest: manifest, to: target)
                try Task.checkCancellation()
                completionHandler(target, item, nil)
            } catch {
                if let staging { try? FileManager.default.removeItem(at: staging) }
                log.error("fetch failed: \(error.localizedDescription, privacy: .public)")
                completionHandler(nil, nil, error)
            }
            progress.completedUnitCount = 1
        }
        progress.cancellationHandler = { task.cancel() }
        return progress
    }

    func createItem(basedOn itemTemplate: NSFileProviderItem, fields: NSFileProviderItemFields, contents url: URL?,
                    options: NSFileProviderCreateItemOptions, request: NSFileProviderRequest,
                    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        let progress = Progress(totalUnitCount: 1)
        let task = Task {
            do {
                let connection = try Connection.load(for: domain.identifier)
                guard connection.writable else {
                    throw CocoaError(.fileWriteNoPermission)
                }
                guard let parent = mirrorPath(itemTemplate.parentItemIdentifier) else {
                    throw NSFileProviderError(.noSuchItem)
                }
                let childPath = parent.isEmpty ? itemTemplate.filename : "\(parent)/\(itemTemplate.filename)"
                if itemTemplate.contentType == .folder {
                    let folder = MirrorItem(path: childPath, record: nil, pins: connection.pins, writable: true)
                    completionHandler(folder, [], false, nil)
                } else {
                    guard let url else { throw CocoaError(.fileReadNoSuchFile) }
                    let record = try await connection.uploadAndCommit(path: childPath, baseRevision: "", fileURL: url)
                    let created = MirrorItem(path: childPath, record: record, pins: connection.pins, writable: true)
                    completionHandler(created, [], false, nil)
                }
            } catch {
                log.error("createItem failed: \(error.localizedDescription, privacy: .public)")
                completionHandler(nil, fields, false, error)
            }
            progress.completedUnitCount = 1
        }
        progress.cancellationHandler = { task.cancel() }
        return progress
    }

    func modifyItem(_ item: NSFileProviderItem, baseVersion version: NSFileProviderItemVersion,
                    changedFields: NSFileProviderItemFields, contents newContents: URL?, options: NSFileProviderModifyItemOptions,
                    request: NSFileProviderRequest,
                    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        let progress = Progress(totalUnitCount: 1)
        let task = Task {
            do {
                let connection = try Connection.load(for: domain.identifier)
                guard connection.writable else {
                    throw CocoaError(.fileWriteNoPermission)
                }
                guard let oldPath = mirrorPath(item.itemIdentifier),
                      let parent = mirrorPath(item.parentItemIdentifier) else {
                    throw NSFileProviderError(.noSuchItem)
                }
                let newPath = parent.isEmpty ? item.filename : "\(parent)/\(item.filename)"
                let baseRev = String(decoding: version.contentVersion, as: UTF8.self)
                if let newContents {
                    let record = try await connection.uploadAndCommit(path: newPath, baseRevision: oldPath == newPath ? baseRev : "", fileURL: newContents)
                    if oldPath != newPath {
                        try? await connection.commitDelete(path: oldPath, baseRevision: baseRev)
                    }
                    let updated = MirrorItem(path: newPath, record: record, pins: connection.pins, writable: true)
                    completionHandler(updated, [], false, nil)
                } else {
                    let catalog = try await connection.catalog()
                    let existing = try catalog.item(at: oldPath, pins: connection.pins, writable: true)
                    completionHandler(existing, [], false, nil)
                }
            } catch {
                log.error("modifyItem failed: \(error.localizedDescription, privacy: .public)")
                completionHandler(nil, changedFields, false, error)
            }
            progress.completedUnitCount = 1
        }
        progress.cancellationHandler = { task.cancel() }
        return progress
    }

    func deleteItem(identifier: NSFileProviderItemIdentifier, baseVersion version: NSFileProviderItemVersion,
                    options: NSFileProviderDeleteItemOptions, request: NSFileProviderRequest,
                    completionHandler: @escaping (Error?) -> Void) -> Progress {
        let progress = Progress(totalUnitCount: 1)
        let task = Task {
            do {
                let connection = try Connection.load(for: domain.identifier)
                guard connection.writable else {
                    throw CocoaError(.fileWriteNoPermission)
                }
                guard let path = mirrorPath(identifier) else {
                    throw NSFileProviderError(.noSuchItem)
                }
                let baseRev = String(decoding: version.contentVersion, as: UTF8.self)
                try await connection.commitDelete(path: path, baseRevision: baseRev)
                completionHandler(nil)
            } catch {
                log.error("deleteItem failed: \(error.localizedDescription, privacy: .public)")
                completionHandler(error)
            }
            progress.completedUnitCount = 1
        }
        progress.cancellationHandler = { task.cancel() }
        return progress
    }

    func enumerator(for containerItemIdentifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest) throws -> NSFileProviderEnumerator {
        guard containerItemIdentifier == .workingSet || mirrorPath(containerItemIdentifier) != nil else {
            throw NSFileProviderError(.noSuchItem)
        }
        return MirrorEnumeration(domain: domain.identifier, container: containerItemIdentifier)
    }
}

final class MirrorEnumeration: NSObject, NSFileProviderEnumerator {
    private let domain: NSFileProviderDomainIdentifier
    private let container: NSFileProviderItemIdentifier

    init(domain: NSFileProviderDomainIdentifier, container: NSFileProviderItemIdentifier) {
        self.domain = domain
        self.container = container
    }

    func invalidate() {}

    func enumerateItems(for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage) {
        Task {
            do {
                let connection = try Connection.load(for: domain)
                let catalog = try await connection.catalog()
                let items = catalog.items(in: container, pins: connection.pins, writable: connection.writable).sorted { $0.path < $1.path }
                let pageSize = 200
                let offset: Int
                if page.rawValue == NSFileProviderPage.initialPageSortedByName as Data
                    || page.rawValue == NSFileProviderPage.initialPageSortedByDate as Data {
                    offset = 0
                } else {
                    let cursor = String(decoding: page.rawValue, as: UTF8.self).split(separator: ":")
                    guard cursor.count == 2, UInt64(cursor[0]) == catalog.sequence,
                          let index = Int(cursor[1]), index >= 0, index <= items.count else {
                        throw NSFileProviderError(.pageExpired)
                    }
                    offset = index
                }
                let end = min(offset + pageSize, items.count)
                let next = end == items.count ? nil : NSFileProviderPage(Data("\(catalog.sequence):\(end)".utf8))
                observer.didEnumerate(Array(items[offset..<end]))
                observer.finishEnumerating(upTo: next)
            } catch {
                observer.finishEnumeratingWithError(error)
            }
        }
    }

    func enumerateChanges(for observer: NSFileProviderChangeObserver, from anchor: NSFileProviderSyncAnchor) {
        Task {
            do {
                let connection = try Connection.load(for: domain)
                let catalog = try await connection.catalog()
                guard let since = UInt64(String(decoding: anchor.rawValue, as: UTF8.self)), since <= catalog.sequence else {
                    throw NSFileProviderError(.syncAnchorExpired)
                }
                let deleted = catalog.deletedPaths.compactMap { path -> NSFileProviderItemIdentifier? in
                    guard container == .workingSet || parentPath(path) == mirrorPath(container) else { return nil }
                    return mirrorID(path)
                }
                observer.didDeleteItems(withIdentifiers: deleted)
                observer.didUpdate(catalog.items(in: container, pins: connection.pins, writable: connection.writable))
                observer.finishEnumeratingChanges(upTo: catalog.anchor, moreComing: false)
            } catch {
                observer.finishEnumeratingWithError(error)
            }
        }
    }

    func currentSyncAnchor(completionHandler: @escaping (NSFileProviderSyncAnchor?) -> Void) {
        Task {
            let connection = try? Connection.load(for: domain)
            let catalog = try? await connection?.catalog()
            completionHandler(catalog?.anchor)
        }
    }
}
