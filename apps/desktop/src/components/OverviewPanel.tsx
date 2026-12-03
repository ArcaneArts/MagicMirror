import { useState } from "react";
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  CloudOff,
  FolderSync,
  Radar,
  Radio,
  ShieldCheck,
  Users,
} from "lucide-react";
import { EmptyState, ListRow, NoticeBanner, SectionCard, StatTile } from "@/components/common";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Progress } from "@/components/ui/progress";
import { formatBytes } from "@/lib/format";
import { discoverLanPeers, resolveConflict } from "@/lib/tauri";
import type { DesktopState, LanBeacon, LiveCoordinatorStatus } from "@/lib/types";

interface OverviewPanelProps {
  state: DesktopState;
  live: LiveCoordinatorStatus;
  onRefresh?: () => Promise<void>;
}

function parseConflictTarget(raw: string): { repoId: string; conflictPath: string } {
  const idx = raw.indexOf(":");
  if (idx > 0) {
    return { repoId: raw.slice(0, idx), conflictPath: raw.slice(idx + 1) };
  }
  return { repoId: "default", conflictPath: raw };
}

export function OverviewPanel({ state, live, onRefresh }: OverviewPanelProps) {
  const [lanPeers, setLanPeers] = useState<LanBeacon[]>([]);
  const [scanning, setScanning] = useState(false);
  const [resolving, setResolving] = useState<string | null>(null);
  const protectionPct =
    live.totalFiles > 0 ? Math.round((live.protectedFiles / live.totalFiles) * 100) : 100;
  const connectedMirrors = state.groups.filter((g) => g.enabled && !g.disconnected).length;

  return (
    <div className="space-y-3">
      <div className="grid grid-cols-3 gap-2">
        <StatTile
          label="Mirrors"
          value={`${connectedMirrors}/${state.groups.length}`}
          icon={<FolderSync className="h-3.5 w-3.5 text-primary" />}
        />
        <StatTile
          label="Peers"
          value={live.activePeers}
          icon={<Users className="h-3.5 w-3.5 text-primary" />}
        />
        <StatTile
          label="Served"
          value={formatBytes(live.bytesServed)}
          icon={<Activity className="h-3.5 w-3.5 text-primary" />}
        />
      </div>

      <SectionCard
        title="Protection"
        icon={<ShieldCheck className="h-3.5 w-3.5 text-primary" />}
        actions={
          <Badge variant={state.paused ? "warning" : live.connected ? "success" : "secondary"}>
            {state.paused ? "Paused" : live.connected ? `${protectionPct}%` : "Idle"}
          </Badge>
        }
        contentClassName="space-y-2"
      >
        <Progress value={live.connected ? protectionPct : 0} />
        <div className="flex items-center justify-between text-[11px] text-muted-foreground">
          <span>
            {live.protectedFiles}/{live.totalFiles} replicated
          </span>
          <span className="font-mono text-[10px]">{live.advertiseUrl || "—"}</span>
        </div>
        {live.error && (
          <NoticeBanner
            tone="warning"
            message={live.error}
            icon={<CloudOff className="h-3.5 w-3.5" />}
          />
        )}
      </SectionCard>

      <div className="grid grid-cols-2 gap-2">
        <SectionCard
          title="Pending"
          actions={
            <Badge variant={live.pendingProtection.length > 0 ? "warning" : "secondary"}>
              {live.pendingProtection.length}
            </Badge>
          }
        >
          {live.pendingProtection.length === 0 ? (
            <EmptyState
              message="None"
              icon={<CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" />}
            />
          ) : (
            <ul className="space-y-1 text-[11px] font-mono text-amber-300">
              {live.pendingProtection.slice(0, 5).map((item) => (
                <li key={item} className="truncate">
                  {item}
                </li>
              ))}
            </ul>
          )}
        </SectionCard>

        <SectionCard
          title="Conflicts"
          actions={
            <Badge variant={live.conflicts.length > 0 ? "destructive" : "secondary"}>
              {live.conflicts.length}
            </Badge>
          }
        >
          {live.conflicts.length === 0 ? (
            <EmptyState
              message="None"
              icon={<CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" />}
            />
          ) : (
            <ul className="space-y-1.5 text-[11px] font-mono text-red-400">
              {live.conflicts.slice(0, 5).map((item) => {
                const { repoId, conflictPath } = parseConflictTarget(item);
                const busy = resolving === item;
                return (
                  <li key={item} className="space-y-1">
                    <div className="flex items-center gap-1 truncate">
                      <AlertTriangle className="h-3 w-3 shrink-0" />
                      <span className="truncate" title={item}>
                        {conflictPath}
                      </span>
                    </div>
                    <div className="flex items-center gap-1 font-sans">
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={busy}
                        className="h-5 px-1.5 text-[10px]"
                        onClick={async () => {
                          setResolving(item);
                          try {
                            await resolveConflict(repoId, conflictPath, "keep-main");
                            if (onRefresh) await onRefresh();
                          } finally {
                            setResolving(null);
                          }
                        }}
                      >
                        Keep Main
                      </Button>
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={busy}
                        className="h-5 px-1.5 text-[10px]"
                        onClick={async () => {
                          setResolving(item);
                          try {
                            await resolveConflict(repoId, conflictPath, "keep-conflict");
                            if (onRefresh) await onRefresh();
                          } finally {
                            setResolving(null);
                          }
                        }}
                      >
                        Use Copy
                      </Button>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </SectionCard>
      </div>

      <SectionCard
        title="LAN Peers"
        icon={<Radar className="h-3.5 w-3.5 text-primary" />}
        actions={
          <Button
            size="sm"
            variant="outline"
            disabled={scanning}
            onClick={async () => {
              setScanning(true);
              try {
                setLanPeers(await discoverLanPeers());
              } finally {
                setScanning(false);
              }
            }}
          >
            {scanning ? "Scanning…" : "Scan"}
          </Button>
        }
        contentClassName="space-y-1.5"
      >
        {lanPeers.length > 0
          ? lanPeers.map((peer) => (
              <ListRow
                key={peer.coordinatorUrl}
                title={peer.hostname}
                subtitle={peer.coordinatorUrl}
                monoSubtitle
                actions={<Badge variant="outline">{peer.repos.length}</Badge>}
              />
            ))
          : null}
      </SectionCard>

      {live.recentEvents.length > 0 && (
        <SectionCard
          title="Activity"
          icon={<Radio className="h-3.5 w-3.5 text-primary" />}
          contentClassName="space-y-1.5"
        >
          {live.recentEvents.slice(0, 6).map((evt, idx) => (
            <ListRow
              key={`${evt.timestamp}-${idx}`}
              title={<span className="font-mono text-[11px]">{evt.path || evt.detail}</span>}
              badges={<Badge variant="outline">{evt.kind}</Badge>}
              actions={
                <span className="text-[10px] text-muted-foreground">
                  {evt.bytes > 0 ? formatBytes(evt.bytes) : evt.detail}
                </span>
              }
              className="py-1.5"
            />
          ))}
        </SectionCard>
      )}
    </div>
  );
}
