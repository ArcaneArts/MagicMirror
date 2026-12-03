import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DestroyMirrorModal } from "@/components/DestroyMirrorModal";
import { ExtensionSetupBanner } from "@/components/ExtensionSetupBanner";
import { ModalDialog, NoticeBanner } from "@/components/common";
import { formatBytes, pathBasename, sanitizeDeviceId } from "@/lib/format";
import type { ExtensionHealth, SyncGroup } from "@/lib/types";

afterEach(() => {
  cleanup();
});

const sampleGroup: SyncGroup = {
  id: "grp-photos",
  name: "Photos",
  rootPath: "/Users/alice/Photos",
  mode: "full-sync",
  backends: ["Local Peer"],
  minIndependentCopies: 1,
  enabled: true,
  repoId: "photos",
  remoteServer: "",
  deviceId: "peer-photos",
  deviceSecret: "",
  peerSecret: "",
  role: "admin",
  finderDomainId: "",
  finderMountPath: "",
  disconnected: false,
};

describe("format helpers", () => {
  it("formats byte sizes cleanly", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2.0 KB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MB");
    expect(formatBytes(2 * 1024 * 1024 * 1024)).toBe("2.00 GB");
  });

  it("extracts folder basenames and sanitizes device IDs", () => {
    expect(pathBasename("/Users/alice/Projects/Demo/")).toBe("Demo");
    expect(sanitizeDeviceId("  My Studio Mac! ")).toBe("my-studio-mac-");
  });
});

describe("ModalDialog", () => {
  it("closes on Escape unless disableClose is set", () => {
    const onClose = vi.fn();
    const { rerender } = render(
      <ModalDialog open title="Test Modal" onClose={onClose}>
        <p>Body</p>
      </ModalDialog>,
    );
    expect(screen.getByText("Test Modal")).toBeTruthy();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    rerender(
      <ModalDialog open title="Locked Modal" disableClose onClose={onClose}>
        <p>Busy</p>
      </ModalDialog>,
    );
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe("NoticeBanner", () => {
  it("renders message and fires onDismiss", () => {
    const onDismiss = vi.fn();
    render(<NoticeBanner tone="success" message="Saved cleanly" onDismiss={onDismiss} />);
    expect(screen.getByText("Saved cleanly")).toBeTruthy();
    fireEvent.click(screen.getByText("Dismiss"));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });
});

describe("ExtensionSetupBanner", () => {
  const baseHealth: ExtensionHealth = {
    supported: true,
    appInstalled: true,
    appPath: "/Users/alice/Applications/Magic Mirror.app",
    unifiedBundle: true,
    finderSyncRegistered: true,
    finderSyncEnabled: true,
    fileProviderRegistered: true,
    fileProviderEnabled: true,
    appGroupDir: "/Users/alice/Library/Group Containers/TEAM.art.arcane.magicmirror",
    needsUserApproval: false,
    issues: [],
  };

  it("auto-hides once both macOS extensions are enabled", () => {
    const { container } = render(
      <ExtensionSetupBanner
        health={baseHealth}
        busy={false}
        onEnable={async () => {}}
        onOpenSettings={async () => {}}
        onRecheck={async () => {}}
      />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("shows Enable and System Settings actions when Finder Menu needs approval", () => {
    const onEnable = vi.fn(async () => {});
    const onOpenSettings = vi.fn(async () => {});
    render(
      <ExtensionSetupBanner
        health={{ ...baseHealth, finderSyncEnabled: false, needsUserApproval: true }}
        busy={false}
        onEnable={onEnable}
        onOpenSettings={onOpenSettings}
        onRecheck={async () => {}}
      />,
    );
    fireEvent.click(screen.getByText("Enable"));
    fireEvent.click(screen.getByText("System Settings"));
    expect(onEnable).toHaveBeenCalledTimes(1);
    expect(onOpenSettings).toHaveBeenCalledTimes(1);
  });
});

describe("DestroyMirrorModal", () => {
  it("triggers materialize-and-remove flow in preview mode", async () => {
    const onClose = vi.fn();
    const onDestroyed = vi.fn();
    render(
      <DestroyMirrorModal group={sampleGroup} onClose={onClose} onDestroyed={onDestroyed} />,
    );
    expect(screen.getByText("Materialize & Remove Connection")).toBeTruthy();
    expect(screen.getByText("Disconnect & Delete")).toBeTruthy();

    fireEvent.click(screen.getByText("Materialize & Remove Connection"));
    await waitFor(() => {
      expect(onDestroyed).toHaveBeenCalledTimes(1);
      expect(onClose).toHaveBeenCalledTimes(1);
    });
  });
});
