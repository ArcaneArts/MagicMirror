import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  CloudOff,
  FolderSync,
  ShieldCheck,
  Users,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Progress } from "@/components/ui/progress";
import type { DesktopState, LiveCoordinatorStatus } from "@/lib/types";

interface OverviewPanelProps {
  state: DesktopState;
  live: LiveCoordinatorStatus;
}

export function OverviewPanel({ state, live }: OverviewPanelProps) {
  const protectionPct =
    live.totalFiles > 0 ? Math.round((live.protectedFiles / live.totalFiles) * 100) : 100;
  const activeMembers = state.memberships.filter((m) => m.status === "active").length;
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
              {live.connected ? "Coordinator live" : "Offline / Idle"}
            </p>
          </CardContent>
        </Card>

        <Card>
          <CardContent className="p-3">
            <div className="flex items-center justify-between text-muted-foreground">
              <span className="text-[11px]">Members</span>
              <Users className="h-3.5 w-3.5 text-primary" />
            </div>
            <div className="mt-1.5 text-lg font-semibold tabular-nums">
              {activeMembers}/{state.memberships.length}
            </div>
            <p className="text-[10px] text-muted-foreground">Active devices</p>
          </CardContent>
        </Card>

        <Card>
          <CardContent className="p-3">
            <div className="flex items-center justify-between text-muted-foreground">
              <span className="text-[11px]">Groups</span>
              <FolderSync className="h-3.5 w-3.5 text-primary" />
            </div>
            <div className="mt-1.5 text-lg font-semibold tabular-nums">
              {enabledGroups}/{state.groups.length}
            </div>
            <p className="text-[10px] text-muted-foreground">Enabled collections</p>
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
            Files become offload-eligible only after an independent provider verifies and retains
            the exact revision.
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
    </div>
  );
}
