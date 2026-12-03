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
}

export interface SyncGroup {
  id: string;
  name: string;
  rootPath: string;
  mode: FolderMode;
  backends: string[];
  minIndependentCopies: number;
  enabled: boolean;
}

export interface AppSettings {
  coordinatorUrl: string;
  deviceToken: string;
  quietSettleSeconds: number;
  defaultMinCopies: number;
  startMinimizedToTray: boolean;
  launchAtLogin: boolean;
  quiescedGitEnabled: boolean;
}

export interface DesktopState {
  paused: boolean;
  memberships: Membership[];
  groups: SyncGroup[];
  settings: AppSettings;
}

export interface LiveCoordinatorStatus {
  connected: boolean;
  sequence: number;
  totalFiles: number;
  protectedFiles: number;
  pendingProtection: string[];
  conflicts: string[];
  projectionAvailable: boolean;
  error?: string | null;
}

export interface DashboardSnapshot {
  state: DesktopState;
  live: LiveCoordinatorStatus;
}
