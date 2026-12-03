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
                    completionHandler(MirrorItem(path: "", record: nil, pins: connection.pins), nil)
                } else {
                    let catalog = try await connection.catalog()
                    completionHandler(try catalog.item(at: path, pins: connection.pins), nil)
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
                let item = try catalog.item(at: path, pins: connection.pins)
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
        completionHandler(nil, fields, false, CocoaError(.fileWriteNoPermission))
        return Progress(totalUnitCount: 0)
    }

    func modifyItem(_ item: NSFileProviderItem, baseVersion version: NSFileProviderItemVersion,
                    changedFields: NSFileProviderItemFields, contents newContents: URL?, options: NSFileProviderModifyItemOptions,
                    request: NSFileProviderRequest,
                    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        completionHandler(nil, changedFields, false, CocoaError(.fileWriteNoPermission))
        return Progress(totalUnitCount: 0)
    }

    func deleteItem(identifier: NSFileProviderItemIdentifier, baseVersion version: NSFileProviderItemVersion,
                    options: NSFileProviderDeleteItemOptions, request: NSFileProviderRequest,
                    completionHandler: @escaping (Error?) -> Void) -> Progress {
        completionHandler(CocoaError(.fileWriteNoPermission))
        return Progress(totalUnitCount: 0)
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
                let items = catalog.items(in: container, pins: connection.pins).sorted { $0.path < $1.path }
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
                observer.didUpdate(catalog.items(in: container, pins: connection.pins))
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
