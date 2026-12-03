import { useCallback, useEffect, useState } from "react";
import {
  Activity,
  FolderSync,
  Pause,
  Play,
  RefreshCw,
  Settings,
  Sparkles,
  Users,
} from "lucide-react";
import { GroupsPanel } from "@/components/GroupsPanel";
import { MembershipsPanel } from "@/components/MembershipsPanel";
import { OverviewPanel } from "@/components/OverviewPanel";
import { SettingsPanel } from "@/components/SettingsPanel";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import {
  getDashboard,
  removeGroup,
  removeMembership,
  saveSettings,
  togglePaused,
  upsertGroup,
  upsertMembership,
} from "@/lib/tauri";
import type { DashboardSnapshot } from "@/lib/types";

export default function App() {
  const [snapshot, setSnapshot] = useState<DashboardSnapshot | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  const refresh = useCallback(async () => {
    setRefreshing(true);
    try {
      const next = await getDashboard();
      setSnapshot(next);
    } finally {
      setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => {
      void refresh();
    }, 5000);
    return () => window.clearInterval(timer);
  }, [refresh]);

  if (!snapshot) {
    return (
      <div className="flex h-screen items-center justify-center text-xs text-muted-foreground">
        Loading Magic Mirror…
      </div>
    );
  }

  const { state, live } = snapshot;

  return (
    <div className="flex min-h-screen flex-col bg-background text-foreground">
      <header className="sticky top-0 z-10 flex items-center justify-between border-b bg-card/80 px-4 py-2.5 backdrop-blur-md">
        <div className="flex items-center gap-2">
          <div className="flex h-7 w-7 items-center justify-center rounded-md bg-primary/15 text-primary">
            <Sparkles className="h-4 w-4" />
          </div>
          <div>
            <div className="flex items-center gap-2">
              <h1 className="text-sm font-semibold leading-none tracking-tight">Magic Mirror</h1>
              <Badge variant={state.paused ? "warning" : live.connected ? "success" : "secondary"}>
                {state.paused ? "Paused" : live.connected ? "Connected" : "Local Tray"}
              </Badge>
            </div>
            <p className="mt-0.5 text-[10px] text-muted-foreground">
              Pure Rust core · System tray control surface
            </p>
          </div>
        </div>
        <div className="flex items-center gap-1.5">
          <Button
            size="sm"
            variant="outline"
            onClick={async () => {
              const updated = await togglePaused(!state.paused);
              setSnapshot({ state: updated, live });
            }}
          >
            {state.paused ? <Play className="h-3 w-3" /> : <Pause className="h-3 w-3" />}
            {state.paused ? "Resume" : "Pause"}
          </Button>
          <Button
            size="icon"
            variant="ghost"
            onClick={() => void refresh()}
            disabled={refreshing}
            title="Refresh coordinator status"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${refreshing ? "animate-spin" : ""}`} />
          </Button>
        </div>
      </header>

      <main className="flex-1 p-3.5">
        <Tabs defaultValue="overview" className="w-full">
          <TabsList>
            <TabsTrigger value="overview">
              <Activity className="h-3.5 w-3.5" />
              Overview
            </TabsTrigger>
            <TabsTrigger value="memberships">
              <Users className="h-3.5 w-3.5" />
              Members
            </TabsTrigger>
            <TabsTrigger value="groups">
              <FolderSync className="h-3.5 w-3.5" />
              Groups
            </TabsTrigger>
            <TabsTrigger value="settings">
              <Settings className="h-3.5 w-3.5" />
              Settings
            </TabsTrigger>
          </TabsList>

          <TabsContent value="overview">
            <OverviewPanel state={state} live={live} />
          </TabsContent>

          <TabsContent value="memberships">
            <MembershipsPanel
              memberships={state.memberships}
              groups={state.groups}
              onUpsert={async (member) => {
                const updated = await upsertMembership(member);
                setSnapshot({ state: updated, live });
              }}
              onRemove={async (id) => {
                const updated = await removeMembership(id);
                setSnapshot({ state: updated, live });
              }}
            />
          </TabsContent>

          <TabsContent value="groups">
            <GroupsPanel
              groups={state.groups}
              activeWorkers={live.activeWorkers}
              onStateChange={(updated) => {
                setSnapshot({ state: updated, live });
                void refresh();
              }}
              onUpsert={async (group) => {
                const updated = await upsertGroup(group);
                setSnapshot({ state: updated, live });
                void refresh();
              }}
              onRemove={async (id) => {
                const updated = await removeGroup(id);
                setSnapshot({ state: updated, live });
                void refresh();
              }}
            />
          </TabsContent>

          <TabsContent value="settings">
            <SettingsPanel
              settings={state.settings}
              advertiseUrl={live.advertiseUrl}
              onSave={async (nextSettings) => {
                const refreshed = await saveSettings(nextSettings);
                setSnapshot(refreshed);
              }}
            />
          </TabsContent>
        </Tabs>
      </main>
    </div>
  );
}
