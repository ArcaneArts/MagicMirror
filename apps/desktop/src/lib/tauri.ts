import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  DashboardSnapshot,
  DesktopState,
  LiveCoordinatorStatus,
  Membership,
  SyncGroup,
} from "./types";

const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

let mockState: DesktopState = {
  paused: false,
  memberships: [
    {
      id: "alpha",
      principal: "cyberpwn",
      deviceName: "MacBook Pro (Workstation)",
      role: "admin",
      peerUrl: "http://127.0.0.1:8101",
      status: "active",
    },
    {
      id: "beta",
      principal: "cyberpwn",
      deviceName: "Linux Seeder",
      role: "write",
      peerUrl: "http://127.0.0.1:8102",
      status: "active",
    },
    {
      id: "finder",
      principal: "cyberpwn",
      deviceName: "Finder On-Demand View",
      role: "read",
      peerUrl: "",
      status: "active",
    },
  ],
  groups: [
    {
      id: "grp-workspace",
      name: "Git Workspace",
      rootPath: "~/development/workspace",
      mode: "on-demand",
      backends: ["Local Peer", "MinIO / S3"],
      minIndependentCopies: 1,
      enabled: true,
    },
  ],
  settings: {
    coordinatorUrl: "http://127.0.0.1:8100",
    deviceToken: "",
    quietSettleSeconds: 2,
    defaultMinCopies: 1,
    startMinimizedToTray: true,
    launchAtLogin: false,
    quiescedGitEnabled: false,
  },
};

function mockLive(): LiveCoordinatorStatus {
  return {
    connected: false,
    sequence: 0,
    totalFiles: 0,
    protectedFiles: 0,
    pendingProtection: [],
    conflicts: [],
    projectionAvailable: false,
    error: "Browser preview mode — connect via Tauri desktop app for live coordinator telemetry.",
  };
}

export async function getDashboard(): Promise<DashboardSnapshot> {
  if (!isTauri) {
    return { state: structuredClone(mockState), live: mockLive() };
  }
  return invoke<DashboardSnapshot>("get_dashboard");
}

export async function togglePaused(paused: boolean): Promise<DesktopState> {
  if (!isTauri) {
    mockState = { ...mockState, paused };
    return structuredClone(mockState);
  }
  return invoke<DesktopState>("set_paused", { paused });
}

export async function upsertMembership(member: Membership): Promise<DesktopState> {
  if (!isTauri) {
    const idx = mockState.memberships.findIndex((m) => m.id === member.id);
    if (idx >= 0) mockState.memberships[idx] = member;
    else mockState.memberships.push(member);
    return structuredClone(mockState);
  }
  return invoke<DesktopState>("upsert_membership", { member });
}

export async function removeMembership(id: string): Promise<DesktopState> {
  if (!isTauri) {
    mockState.memberships = mockState.memberships.filter((m) => m.id !== id);
    return structuredClone(mockState);
  }
  return invoke<DesktopState>("remove_membership", { id });
}

export async function upsertGroup(group: SyncGroup): Promise<DesktopState> {
  if (!isTauri) {
    const idx = mockState.groups.findIndex((g) => g.id === group.id);
    if (idx >= 0) mockState.groups[idx] = group;
    else mockState.groups.push(group);
    return structuredClone(mockState);
  }
  return invoke<DesktopState>("upsert_group", { group });
}

export async function removeGroup(id: string): Promise<DesktopState> {
  if (!isTauri) {
    mockState.groups = mockState.groups.filter((g) => g.id !== id);
    return structuredClone(mockState);
  }
  return invoke<DesktopState>("remove_group", { id });
}

export async function saveSettings(settings: AppSettings): Promise<DashboardSnapshot> {
  if (!isTauri) {
    mockState = { ...mockState, settings };
    return { state: structuredClone(mockState), live: mockLive() };
  }
  return invoke<DashboardSnapshot>("save_settings", { settings });
}
