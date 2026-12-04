import AppKit
import Cocoa
import FinderSync
import Foundation
import os

private struct TrayBridgeMirror: Decodable {
    let id: String
    let name: String
    let path: String
    let finderMountPath: String
    let mode: String
    let disconnected: Bool
}

private struct TrayBridgeConfig: Decodable {
    let ipcUrl: String
    let ipcToken: String
    let mirrors: [TrayBridgeMirror]
}

final class FinderSync: FIFinderSync {
    private let log = Logger(subsystem: "art.arcane.magicmirror", category: "findersync")
    private var lastSelectedPath: String?

    override init() {
        super.init()
        FIFinderSyncController.default().directoryURLs = [URL(fileURLWithPath: "/")]
        if let connectedImg = NSImage(systemSymbolName: "checkmark.icloud.fill", accessibilityDescription: "Connected") {
            FIFinderSyncController.default().setBadgeImage(connectedImg, label: "Magic Mirror Connected", forBadgeIdentifier: "connected")
        }
        if let disconnectedImg = NSImage(systemSymbolName: "icloud.slash", accessibilityDescription: "Disconnected") {
            FIFinderSyncController.default().setBadgeImage(disconnectedImg, label: "Magic Mirror Disconnected", forBadgeIdentifier: "disconnected")
        }
    }

    private func loadBridge() -> TrayBridgeConfig? {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "MirrorGroup") as? String else {
            log.error("MirrorGroup missing from Info.plist")
            return nil
        }
        guard let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group) else {
            log.error("App Group container unavailable for \(group, privacy: .public)")
            return nil
        }
        let url = container.appendingPathComponent("tray-bridge.json")
        guard let data = try? Data(contentsOf: url) else {
            log.warning("tray-bridge.json not found at \(url.path, privacy: .public)")
            return nil
        }
        guard let decoded = try? JSONDecoder().decode(TrayBridgeConfig.self, from: data) else {
            log.error("tray-bridge.json failed to decode")
            return nil
        }
        return decoded
    }

    private func normalizedPath(_ url: URL) -> String {
        url.resolvingSymlinksInPath().standardizedFileURL.path
    }

    private func findMirror(for url: URL, in bridge: TrayBridgeConfig?) -> TrayBridgeMirror? {
        guard let bridge else { return nil }
        let raw = url.standardizedFileURL.path
        let resolved = normalizedPath(url)
        return bridge.mirrors.first { mirror in
            (!mirror.path.isEmpty && (mirror.path == raw || mirror.path == resolved))
                || (!mirror.finderMountPath.isEmpty && (mirror.finderMountPath == raw || mirror.finderMountPath == resolved))
        }
    }

    override func requestBadgeIdentifier(for url: URL) {
        let bridge = loadBridge()
        if let mirror = findMirror(for: url, in: bridge) {
            FIFinderSyncController.default().setBadgeIdentifier(
                mirror.disconnected ? "disconnected" : "connected",
                for: url
            )
        } else {
            FIFinderSyncController.default().setBadgeIdentifier("", for: url)
        }
    }

    override func menu(for menuKind: FIMenuKind) -> NSMenu {
        let menu = NSMenu(title: "")
        guard menuKind == .contextualMenuForItems || menuKind == .contextualMenuForContainer else {
            return menu
        }

        let targetURL: URL?
        if menuKind == .contextualMenuForItems,
           let items = FIFinderSyncController.default().selectedItemURLs(),
           items.count == 1 {
            targetURL = items.first
        } else {
            targetURL = FIFinderSyncController.default().targetedURL()
        }

        guard let folderURL = targetURL else { return menu }
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: folderURL.path, isDirectory: &isDirectory),
              isDirectory.boolValue else {
            return menu
        }

        lastSelectedPath = folderURL.standardizedFileURL.path
        let bridge = loadBridge()
        let existing = findMirror(for: folderURL, in: bridge)

        let rootItem = NSMenuItem(title: "Magic Mirror", action: nil, keyEquivalent: "")
        let sub = NSMenu(title: "Magic Mirror")

        if let existing {
            if existing.disconnected {
                let connectItem = NSMenuItem(title: "Connect", action: #selector(handleConnect(_:)), keyEquivalent: "")
                connectItem.target = self
                sub.addItem(connectItem)
            } else {
                let disconnectItem = NSMenuItem(title: "Disconnect", action: #selector(handleDisconnect(_:)), keyEquivalent: "")
                disconnectItem.target = self
                sub.addItem(disconnectItem)
            }
            sub.addItem(NSMenuItem.separator())
            let destroyItem = NSMenuItem(title: "Destroy…", action: #selector(handleDestroy(_:)), keyEquivalent: "")
            destroyItem.target = self
            sub.addItem(destroyItem)
        } else {
            let seedItem = NSMenuItem(title: "Create Seed Mirror", action: #selector(handleCreateSeed(_:)), keyEquivalent: "")
            seedItem.target = self
            sub.addItem(seedItem)

            let mirrorItem = NSMenuItem(title: "Create Mirror…", action: #selector(handleCreateMirror(_:)), keyEquivalent: "")
            mirrorItem.target = self
            sub.addItem(mirrorItem)
        }

        rootItem.submenu = sub
        menu.addItem(rootItem)
        return menu
    }

    @objc func handleCreateSeed(_ sender: AnyObject?) {
        dispatch(action: "create-seed")
    }

    @objc func handleCreateMirror(_ sender: AnyObject?) {
        dispatch(action: "create-mirror")
    }

    @objc func handleDisconnect(_ sender: AnyObject?) {
        dispatch(action: "disconnect")
    }

    @objc func handleConnect(_ sender: AnyObject?) {
        dispatch(action: "connect")
    }

    @objc func handleDestroy(_ sender: AnyObject?) {
        dispatch(action: "destroy")
    }

    private func resolveActionPath() -> String? {
        if let items = FIFinderSyncController.default().selectedItemURLs(),
           items.count == 1,
           let first = items.first {
            return first.standardizedFileURL.path
        }
        if let path = lastSelectedPath, !path.isEmpty {
            return path
        }
        return FIFinderSyncController.default().targetedURL()?.standardizedFileURL.path
    }

    private func dispatch(action: String) {
        guard let path = resolveActionPath(),
              let bridge = loadBridge(),
              let url = URL(string: bridge.ipcUrl) else {
            log.error("Magic Mirror tray bridge unavailable for action \(action, privacy: .public)")
            return
        }
        log.info("dispatching Finder action \(action, privacy: .public) -> \(bridge.ipcUrl, privacy: .public)")
        var request = URLRequest(url: url, timeoutInterval: 10)
        request.httpMethod = "POST"
        request.setValue("Bearer \(bridge.ipcToken)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try? JSONSerialization.data(withJSONObject: [
            "action": action,
            "path": path,
        ])
        URLSession.shared.dataTask(with: request) { [log] data, response, error in
            if let error {
                log.error("tray dispatch failed: \(error.localizedDescription, privacy: .public)")
            } else if let http = response as? HTTPURLResponse, http.statusCode != 200 {
                let msg = data.flatMap { String(data: $0, encoding: .utf8) } ?? ""
                log.error("tray dispatch HTTP \(http.statusCode): \(msg, privacy: .public)")
            }
        }.resume()
    }
}
