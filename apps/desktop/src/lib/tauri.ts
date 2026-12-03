import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  DashboardSnapshot,
  DesktopState,
  DestroyMaterializeResponse,
  ExtensionHealth,
  GcReport,
  HistoryEntry,
  InviteRecord,
  JoinRepositoryRequest,
  JoinRepositoryResponse,
  LanBeacon,
  LiveCoordinatorStatus,
  LiveMemberView,
  Membership,
  RepoAvailability,
  RepoHistoryResponse,
  ShareFolderRequest,
  ShareFolderResponse,
  SyncGroup,
} from "./types";

const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

let mockState: DesktopState = {
  paused: false,
  hostId: "host-preview",
  localPeerSecret: "",
  localAdminSecret: "",
  memberships: [
    {
      id: "local-admin",
      principal: "cyberpwn",
      deviceName: "This Mac (Operator)",
      role: "admin",
      peerUrl: "",
      status: "active",
      hostId: "host-preview",
    },
  ],
  groups: [],
  settings: {
    coordinatorUrl: "http://127.0.0.1:8100",
    deviceToken: "",
    quietSettleSeconds: 2,
    defaultMinCopies: 1,
    startMinimizedToTray: true,
    launchAtLogin: false,
    quiescedGitEnabled: false,
    embeddedCoordinatorEnabled: true,
    coordinatorPort: 8100,
    allowLan: true,
    advertiseUrl: "",
    s3Endpoint: "",
    s3Bucket: "",
    s3AccessKey: "",
    s3SecretKey: "",
    s3External: false,
    gcsBucket: "",
    gcsEndpoint: "",
    gcsToken: "",
    gcsExternal: false,
    bandwidthLimitKbps: 0,
    tlsEnabled: false,
  },
};

function mockLive(): LiveCoordinatorStatus {
  return {
    connected: false,
    embeddedRunning: false,
    advertiseUrl: "http://127.0.0.1:8100",
    activeWorkers: [],
    sequence: 0,
    totalFiles: 0,
    protectedFiles: 0,
    pendingProtection: [],
    conflicts: [],
    activePeers: 0,
    bytesServed: 0,
    recentEvents: [],
    projectionAvailable: false,
    error: "Browser preview mode — launch via Tauri desktop app for live Rust workers.",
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

export async function disconnectMirror(id: string): Promise<DesktopState> {
  if (!isTauri) {
    mockState.groups = mockState.groups.map((g) => (g.id === id ? { ...g, disconnected: true } : g));
    return structuredClone(mockState);
  }
  return invoke<DesktopState>("disconnect_mirror", { id });
}

export async function connectMirror(id: string): Promise<DesktopState> {
  if (!isTauri) {
    mockState.groups = mockState.groups.map((g) => (g.id === id ? { ...g, disconnected: false } : g));
    return structuredClone(mockState);
  }
  return invoke<DesktopState>("connect_mirror", { id });
}

export async function destroyMirrorMaterialize(id: string): Promise<DestroyMaterializeResponse> {
  if (!isTauri) {
    mockState.groups = mockState.groups.filter((g) => g.id !== id);
    return {
      state: structuredClone(mockState),
      report: { downloaded: 0, alreadyPresent: 0, unavailable: [] },
    };
  }
  return invoke<DestroyMaterializeResponse>("destroy_mirror_materialize", { id });
}

export async function destroyMirrorDelete(id: string): Promise<DesktopState> {
  if (!isTauri) {
    mockState.groups = mockState.groups.filter((g) => g.id !== id);
    return structuredClone(mockState);
  }
  return invoke<DesktopState>("destroy_mirror_delete", { id });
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

export async function shareFolder(request: ShareFolderRequest): Promise<ShareFolderResponse> {
  if (!isTauri) {
    const group: SyncGroup = {
      id: `grp-${Date.now()}`,
      name: request.name,
      rootPath: request.rootPath,
      mode: request.mode,
      backends: ["Local Peer"],
      minIndependentCopies: Math.max(1, request.minIndependentCopies),
      enabled: true,
      repoId: request.name.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
      remoteServer: "",
      deviceId: "peer-preview",
      deviceSecret: "",
      peerSecret: "",
      role: "admin",
      finderDomainId: "",
      finderMountPath: "",
      disconnected: false,
    };
    mockState.groups.push(group);
    return {
      state: structuredClone(mockState),
      group,
      readInviteKey: "mm1:preview-read-key",
      writeInviteKey: "mm1:preview-write-key",
    };
  }
  return invoke<ShareFolderResponse>("share_folder", { request });
}

export async function createRepoInvite(repoId: string, role: string): Promise<string> {
  if (!isTauri) return `mm1:preview-${repoId}-${role}`;
  return invoke<string>("create_repo_invite", { repoId, role });
}

export async function joinRepository(
  request: JoinRepositoryRequest,
): Promise<JoinRepositoryResponse> {
  if (!isTauri) {
    const group: SyncGroup = {
      id: `grp-join-${Date.now()}`,
      name: "Joined Preview Repo",
      rootPath: request.destinationPath,
      mode: request.mode,
      backends: ["Remote Peer"],
      minIndependentCopies: 1,
      enabled: true,
      repoId: "joined-preview",
      remoteServer: "http://127.0.0.1:8100",
      deviceId: "joined-dev",
      deviceSecret: "",
      peerSecret: "",
      role: "read",
      finderDomainId: "",
      finderMountPath: "",
      disconnected: false,
    };
    mockState.groups.push(group);
    return { state: structuredClone(mockState), group, finderNotice: "Browser preview join." };
  }
  return invoke<JoinRepositoryResponse>("join_repository", { request });
}

export async function listLiveMembers(repoId: string): Promise<LiveMemberView[]> {
  if (!isTauri) return [];
  return invoke<LiveMemberView[]>("list_live_members", { repoId });
}

export async function updateLiveMember(
  repoId: string,
  deviceId: string,
  role?: string,
  revoked?: boolean,
): Promise<LiveMemberView> {
  return invoke<LiveMemberView>("update_live_member", { repoId, deviceId, role, revoked });
}

export async function pickFolder(): Promise<string | null> {
  if (!isTauri) return null;
  return invoke<string | null>("pick_folder");
}

export async function discoverLanPeers(): Promise<LanBeacon[]> {
  if (!isTauri) return [];
  return invoke<LanBeacon[]>("discover_lan_peers");
}

function mockExtensionHealth(): ExtensionHealth {
  return {
    supported: false,
    appInstalled: false,
    appPath: "",
    unifiedBundle: false,
    finderSyncRegistered: false,
    finderSyncEnabled: false,
    fileProviderRegistered: false,
    fileProviderEnabled: false,
    appGroupDir: "",
    needsUserApproval: false,
    issues: [],
  };
}

export async function getExtensionHealth(): Promise<ExtensionHealth> {
  if (!isTauri) return mockExtensionHealth();
  return invoke<ExtensionHealth>("get_extension_health");
}

export async function setupMacosExtensions(): Promise<ExtensionHealth> {
  if (!isTauri) return mockExtensionHealth();
  return invoke<ExtensionHealth>("setup_macos_extensions");
}

export async function openExtensionSettings(): Promise<void> {
  if (!isTauri) return;
  return invoke<void>("open_extension_settings");
}

export async function listRepoInvites(repoId: string): Promise<InviteRecord[]> {
  if (!isTauri) return [];
  return invoke<InviteRecord[]>("list_repo_invites", { repoId });
}

export async function revokeRepoInvite(repoId: string, code: string): Promise<void> {
  if (!isTauri) return;
  return invoke<void>("revoke_repo_invite", { repoId, code });
}

export async function getRepoAvailability(repoId: string): Promise<RepoAvailability> {
  if (!isTauri) {
    return { repoId, sequence: 0, items: [] };
  }
  return invoke<RepoAvailability>("get_repo_availability", { repoId });
}

export async function getRepoHistory(
  repoId: string,
  pathFilter?: string,
): Promise<RepoHistoryResponse> {
  if (!isTauri) {
    return { repoId, sequence: 0, entries: [] };
  }
  return invoke<RepoHistoryResponse>("get_repo_history", {
    repoId,
    pathFilter: pathFilter || null,
  });
}

export async function restoreFileRevision(
  repoId: string,
  path: string,
  revision: string,
): Promise<HistoryEntry> {
  if (!isTauri) {
    return { path, revision, origin: "preview" };
  }
  return invoke<HistoryEntry>("restore_file_revision", { repoId, path, revision });
}

export async function resolveConflict(
  repoId: string,
  conflictPath: string,
  strategy: "keep-main" | "keep-conflict",
): Promise<void> {
  if (!isTauri) return;
  await invoke("resolve_conflict", { repoId, conflictPath, strategy });
}

export async function runChunkGc(): Promise<GcReport> {
  if (!isTauri) {
    return { scanned: 0, removed: 0, bytesReclaimed: 0, kept: 0 };
  }
  return invoke<GcReport>("run_chunk_gc");
}
