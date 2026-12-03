export type MemberRole = "read" | "write" | "admin";
export type MemberStatus = "active" | "offline" | "revoked";
export type FolderMode = "on-demand" | "full-sync" | "seeder";

export interface Membership {
  id: string;
  principal: string;
  deviceName: string;
  role: MemberRole;
  peerUrl: string;
  status: MemberStatus;
  hostId?: string;
  lastSeen?: number;
}

export interface SyncGroup {
  id: string;
  name: string;
  rootPath: string;
  mode: FolderMode;
  backends: string[];
  minIndependentCopies: number;
  enabled: boolean;
  repoId: string;
  remoteServer: string;
  deviceId: string;
  deviceSecret: string;
  peerSecret: string;
  role: string;
  finderDomainId: string;
  finderMountPath: string;
  disconnected: boolean;
}

export interface AppSettings {
  coordinatorUrl: string;
  deviceToken: string;
  quietSettleSeconds: number;
  defaultMinCopies: number;
  startMinimizedToTray: boolean;
  launchAtLogin: boolean;
  quiescedGitEnabled: boolean;
  embeddedCoordinatorEnabled: boolean;
  coordinatorPort: number;
  allowLan: boolean;
  advertiseUrl: string;
  s3Endpoint: string;
  s3Bucket: string;
  s3AccessKey: string;
  s3SecretKey: string;
  s3External: boolean;
  gcsBucket: string;
  gcsEndpoint: string;
  gcsToken: string;
  gcsExternal: boolean;
  bandwidthLimitKbps: number;
  tlsEnabled: boolean;
}

export interface DesktopState {
  paused: boolean;
  hostId: string;
  localPeerSecret: string;
  localAdminSecret: string;
  memberships: Membership[];
  groups: SyncGroup[];
  settings: AppSettings;
}

export interface ActivityEvent {
  timestamp: number;
  kind: string;
  path: string;
  detail: string;
  bytes: number;
}

export interface LiveCoordinatorStatus {
  connected: boolean;
  embeddedRunning: boolean;
  advertiseUrl: string;
  activeWorkers: string[];
  sequence: number;
  totalFiles: number;
  protectedFiles: number;
  pendingProtection: string[];
  conflicts: string[];
  activePeers: number;
  bytesServed: number;
  recentEvents: ActivityEvent[];
  projectionAvailable: boolean;
  error?: string | null;
}

export interface DashboardSnapshot {
  state: DesktopState;
  live: LiveCoordinatorStatus;
}

export interface ShareFolderRequest {
  name: string;
  rootPath: string;
  mode: FolderMode;
  minIndependentCopies: number;
}

export interface ShareFolderResponse {
  state: DesktopState;
  group: SyncGroup;
  readInviteKey: string;
  writeInviteKey: string;
}

export interface JoinRepositoryRequest {
  inviteKey: string;
  mode: FolderMode;
  destinationPath: string;
  customName?: string;
  deviceName: string;
  principal: string;
}

export interface MaterializeReport {
  downloaded: number;
  alreadyPresent: number;
  unavailable: string[];
}

export interface DestroyMaterializeResponse {
  state: DesktopState;
  report: MaterializeReport;
}

export interface FinderActionPayload {
  action: string;
  path: string;
  defaultName: string;
  groupId: string;
  inviteKey: string;
}

export interface JoinRepositoryResponse {
  state: DesktopState;
  group: SyncGroup;
  finderNotice?: string | null;
}

export interface LiveMemberView {
  id: string;
  principal: string;
  deviceName: string;
  role: string;
  peer: string;
  hostId: string;
  write: boolean;
  revoked: boolean;
  lastSeen: number;
}

export interface LanBeacon {
  hostId: string;
  hostname: string;
  coordinatorUrl: string;
  repos: string[];
  timestamp: number;
}

export interface ExtensionHealth {
  supported: boolean;
  appInstalled: boolean;
  appPath: string;
  unifiedBundle: boolean;
  finderSyncRegistered: boolean;
  finderSyncEnabled: boolean;
  fileProviderRegistered: boolean;
  fileProviderEnabled: boolean;
  appGroupDir: string;
  needsUserApproval: boolean;
  issues: string[];
}

export interface InviteRecord {
  code: string;
  repoId: string;
  role: string;
  expiresAt: number;
  maxUses: number;
  uses: number;
}

export interface RevisionAvailability {
  revision: string;
  path: string;
  size: number;
  cloud: boolean;
  peers: string[];
}

export interface RepoAvailability {
  repoId: string;
  sequence: number;
  items: RevisionAvailability[];
}

export interface HistoryEntry {
  path: string;
  revision: string;
  origin: string;
  conflict?: boolean;
  manifest?: {
    digest: string;
    size: number;
    mode: number;
  } | null;
}

export interface RepoHistoryResponse {
  repoId: string;
  sequence: number;
  entries: HistoryEntry[];
}

export interface GcReport {
  scanned: number;
  removed: number;
  bytesReclaimed: number;
  kept: number;
}
