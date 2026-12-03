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
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Progress } from "@/components/ui/progress";
import { discoverLanPeers } from "@/lib/tauri";
import type { DesktopState, LanBeacon, LiveCoordinatorStatus } from "@/lib/types";

interface OverviewPanelProps {
  state: DesktopState;
  live: LiveCoordinatorStatus;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function OverviewPanel({ state, live }: OverviewPanelProps) {
  const [lanPeers, setLanPeers] = useState<LanBeacon[]>([]);
  const [scanning, setScanning] = useState(false);
  const protectionPct =
    live.totalFiles > 0 ? Math.round((live.protectedFiles / live.totalFiles) * 100) : 100;
  const enabledGroups = state.groups.filter((g) => g.enabled).length;

  return (
    <div className="space-y-3">
      <div className="grid grid-cols-3 gap-2">
        <Card>
          <CardContent className="p-3">
            <div className="flex items-center justify-between text-muted-foreground">
              <span className="text-[11px]">Sequence</span>
              <Activity className="h-3.5 w-3.5 text-primary" />
            </div>
            <div className="mt-1.5 text-lg font-semibold tabular-nums">
              {live.connected ? `#${live.sequence}` : "—"}
            </div>
            <p className="text-[10px] text-muted-foreground">
              {live.embeddedRunning ? "Embedded Rust live" : live.connected ? "Connected" : "Standby"}
            </p>
          </CardContent>
        </Card>

        <Card>
          <CardContent className="p-3">
            <div className="flex items-center justify-between text-muted-foreground">
              <span className="text-[11px]">Workers</span>
              <FolderSync className="h-3.5 w-3.5 text-primary" />
            </div>
            <div className="mt-1.5 text-lg font-semibold tabular-nums">
              {live.activeWorkers.length}/{enabledGroups}
            </div>
            <p className="text-[10px] text-muted-foreground">
              Served {formatBytes(live.bytesServed)}
            </p>
          </CardContent>
        </Card>

        <Card>
          <CardContent className="p-3">
            <div className="flex items-center justify-between text-muted-foreground">
              <span className="text-[11px]">Peers</span>
              <Users className="h-3.5 w-3.5 text-primary" />
            </div>
            <div className="mt-1.5 text-lg font-semibold tabular-nums">
              {live.activePeers}
            </div>
            <p className="text-[10px] text-muted-foreground">Active in last 60s</p>
          </CardContent>
        </Card>
      </div>

      <Card>
        <CardHeader>
          <div className="flex items-center justify-between">
            <CardTitle className="flex items-center gap-1.5">
              <ShieldCheck className="h-3.5 w-3.5 text-primary" />
              Offload Protection &amp; Sync Progress
            </CardTitle>
            <Badge variant={state.paused ? "warning" : live.connected ? "success" : "secondary"}>
              {state.paused ? "Paused" : live.connected ? `${protectionPct}% Protected` : "Standby"}
            </Badge>
          </div>
          <CardDescription>
            LAN coordinator: <span className="font-mono">{live.advertiseUrl || "—"}</span>
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2.5">
          <Progress value={live.connected ? protectionPct : 0} />
          <div className="flex items-center justify-between text-[11px] text-muted-foreground">
            <span>
              {live.protectedFiles} of {live.totalFiles} files externally retained
            </span>
            <span>Quiet settle: {state.settings.quietSettleSeconds}s</span>
          </div>
          {live.error && (
            <div className="flex items-start gap-2 rounded-md border border-amber-500/25 bg-amber-500/10 p-2 text-[11px] text-amber-200">
              <CloudOff className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span className="leading-snug">{live.error}</span>
            </div>
          )}
        </CardContent>
      </Card>

      <div className="grid grid-cols-2 gap-2">
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center justify-between">
              <span>Pending Protection</span>
              <Badge variant={live.pendingProtection.length > 0 ? "warning" : "secondary"}>
                {live.pendingProtection.length}
              </Badge>
            </CardTitle>
          </CardHeader>
          <CardContent>
            {live.pendingProtection.length === 0 ? (
              <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" />
                No unprotected revisions
              </div>
            ) : (
              <ul className="space-y-1 text-[11px] font-mono text-amber-300">
                {live.pendingProtection.slice(0, 5).map((item) => (
                  <li key={item} className="truncate">
                    {item}
                  </li>
                ))}
              </ul>
            )}
          </CardContent>
        </Card>

        <Card>
          <CardHeader>
            <CardTitle className="flex items-center justify-between">
              <span>Conflicts</span>
              <Badge variant={live.conflicts.length > 0 ? "destructive" : "secondary"}>
                {live.conflicts.length}
              </Badge>
            </CardTitle>
          </CardHeader>
          <CardContent>
            {live.conflicts.length === 0 ? (
              <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" />
                No conflict copies
              </div>
            ) : (
              <ul className="space-y-1 text-[11px] font-mono text-red-400">
                {live.conflicts.slice(0, 5).map((item) => (
                  <li key={item} className="flex items-center gap-1 truncate">
                    <AlertTriangle className="h-3 w-3 shrink-0" />
                    <span className="truncate">{item}</span>
                  </li>
                ))}
              </ul>
            )}
          </CardContent>
        </Card>
      </div>

      <Card>
        <CardHeader>
          <div className="flex items-center justify-between">
            <CardTitle className="flex items-center gap-1.5">
              <Radar className="h-3.5 w-3.5 text-primary" />
              Nearby LAN Peers
            </CardTitle>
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
              {scanning ? "Scanning…" : "Scan LAN"}
            </Button>
          </div>
          <CardDescription>
            Broadcasts UDP beacons on port 41819 when LAN sharing is enabled.
          </CardDescription>
        </CardHeader>
        <CardContent>
          {lanPeers.length === 0 ? (
            <p className="text-[11px] text-muted-foreground">
              Click Scan LAN to discover nearby Magic Mirror coordinators.
            </p>
          ) : (
            <ul className="space-y-1.5 text-[11px]">
              {lanPeers.map((peer) => (
                <li
                  key={peer.coordinatorUrl}
                  className="flex items-center justify-between gap-2 rounded border border-border/60 bg-background/40 px-2 py-1.5"
                >
                  <div className="min-w-0">
                    <div className="font-medium truncate">{peer.hostname}</div>
                    <div className="font-mono text-[10px] text-muted-foreground truncate">
                      {peer.coordinatorUrl}
                    </div>
                  </div>
                  <Badge variant="outline">{peer.repos.length} repos</Badge>
                </li>
              ))}
            </ul>
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <Radio className="h-3.5 w-3.5 text-primary" />
            Recent Sync Activity
          </CardTitle>
        </CardHeader>
        <CardContent>
          {live.recentEvents.length === 0 ? (
            <p className="text-[11px] text-muted-foreground">
              Share a folder or join a repository under Groups to see live sync activity.
            </p>
          ) : (
            <ul className="space-y-1.5 text-[11px]">
              {live.recentEvents.slice(0, 6).map((evt, idx) => (
                <li
                  key={`${evt.timestamp}-${idx}`}
                  className="flex items-center justify-between gap-2 rounded border border-border/60 bg-background/40 px-2 py-1"
                >
                  <div className="min-w-0 truncate">
                    <Badge variant="outline" className="mr-1.5">
                      {evt.kind}
                    </Badge>
                    <span className="font-mono">{evt.path || evt.detail}</span>
                  </div>
                  <span className="shrink-0 text-[10px] text-muted-foreground">
                    {evt.bytes > 0 ? formatBytes(evt.bytes) : evt.detail}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
