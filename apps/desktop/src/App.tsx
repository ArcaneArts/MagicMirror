import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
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
import { CreateMirrorModal } from "@/components/CreateMirrorModal";
import { DestroyMirrorModal } from "@/components/DestroyMirrorModal";
import { ExtensionSetupBanner } from "@/components/ExtensionSetupBanner";
import { GroupsPanel } from "@/components/GroupsPanel";
import { MembershipsPanel } from "@/components/MembershipsPanel";
import { MirrorInspectorModal } from "@/components/MirrorInspectorModal";
import { OverviewPanel } from "@/components/OverviewPanel";
import { SettingsPanel } from "@/components/SettingsPanel";
import { NoticeBanner } from "@/components/common";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import {
  getDashboard,
  getExtensionHealth,
  openExtensionSettings,
  removeMembership,
  saveSettings,
  setupMacosExtensions,
  togglePaused,
  upsertMembership,
} from "@/lib/tauri";
import type {
  DashboardSnapshot,
  ExtensionHealth,
  FinderActionPayload,
  SyncGroup,
} from "@/lib/types";

const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export default function App() {
  const [snapshot, setSnapshot] = useState<DashboardSnapshot | null>(null);
  const [extensions, setExtensions] = useState<ExtensionHealth | null>(null);
  const [extensionBusy, setExtensionBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [tab, setTab] = useState("mirrors");
  const [banner, setBanner] = useState<string | null>(null);

  const [createModal, setCreateModal] = useState<{ open: boolean; path: string; name: string }>({
    open: false,
    path: "",
    name: "",
  });
  const [destroyTarget, setDestroyTarget] = useState<SyncGroup | null>(null);
  const [inspectTarget, setInspectTarget] = useState<SyncGroup | null>(null);

  const refreshExtensions = useCallback(async () => {
    try {
      const next = await getExtensionHealth();
      setExtensions(next);
    } catch {
      // Non-macOS or unavailable
    }
  }, []);

  const handleSetupExtensions = useCallback(async () => {
    setExtensionBusy(true);
    try {
      const next = await setupMacosExtensions();
      setExtensions(next);
      if (next.appInstalled && next.finderSyncEnabled && next.fileProviderEnabled) {
        setBanner("Finder extensions enabled.");
      }
    } finally {
      setExtensionBusy(false);
    }
  }, []);

  const handleOpenExtensionSettings = useCallback(async () => {
    await openExtensionSettings();
  }, []);

  const refresh = useCallback(async () => {
    setRefreshing(true);
    try {
      const [next, ext] = await Promise.all([getDashboard(), getExtensionHealth()]);
      setSnapshot(next);
      setExtensions(ext);
    } finally {
      setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => {
      void refresh();
    }, 5000);
    const onFocus = () => {
      void refreshExtensions();
    };
    window.addEventListener("focus", onFocus);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
    };
  }, [refresh, refreshExtensions]);

  useEffect(() => {
    if (!isTauri) return;
    let unlisten: (() => void) | undefined;
    void listen<FinderActionPayload>("finder-action", async (event) => {
      const payload = event.payload;
      const latest = await getDashboard();
      setSnapshot(latest);
      setTab("mirrors");
      if (payload.action === "create-mirror") {
        setCreateModal({ open: true, path: payload.path, name: payload.defaultName });
      } else if (payload.action === "destroy") {
        const match = latest.state.groups.find((g) => g.id === payload.groupId) ?? null;
        if (match) setDestroyTarget(match);
      } else if (payload.action === "seed-created") {
        if (payload.inviteKey) {
          void navigator.clipboard.writeText(payload.inviteKey);
        }
        setBanner(`Seed mirror "${payload.defaultName}" created. Invite key copied.`);
      } else if (payload.action === "disconnect") {
        setBanner(`Disconnected "${payload.defaultName}".`);
      } else if (payload.action === "connect") {
        setBanner(`Connected "${payload.defaultName}".`);
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      if (unlisten) unlisten();
    };
  }, []);

  if (!snapshot) {
    return (
      <div className="flex h-screen items-center justify-center text-xs text-muted-foreground">
        Loading…
      </div>
    );
  }

  const { state, live } = snapshot;

  return (
    <div className="flex min-h-screen flex-col bg-background text-foreground">
      <header className="sticky top-0 z-10 flex items-center justify-between border-b bg-card/85 px-4 py-2.5 backdrop-blur-md">
        <div className="flex items-center gap-2">
          <div className="flex h-6 w-6 items-center justify-center rounded-md bg-primary/15 text-primary">
            <Sparkles className="h-3.5 w-3.5" />
          </div>
          <h1 className="text-sm font-semibold leading-none tracking-tight">Magic Mirror</h1>
          <span
            className={`h-2 w-2 rounded-full ${
              state.paused ? "bg-amber-400" : live.connected ? "bg-emerald-400" : "bg-zinc-500"
            }`}
            title={state.paused ? "Paused" : live.connected ? "Online" : "Offline"}
          />
        </div>
        <div className="flex items-center gap-1">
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
            title="Refresh"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${refreshing ? "animate-spin" : ""}`} />
          </Button>
        </div>
      </header>

      <main className="flex-1 p-3.5">
        <ExtensionSetupBanner
          health={extensions}
          busy={extensionBusy}
          onEnable={handleSetupExtensions}
          onOpenSettings={handleOpenExtensionSettings}
          onRecheck={refreshExtensions}
        />

        {banner && (
          <NoticeBanner
            tone="success"
            message={banner}
            onDismiss={() => setBanner(null)}
            className="mb-3"
          />
        )}

        <Tabs value={tab} onValueChange={setTab} className="w-full">
          <TabsList>
            <TabsTrigger value="overview">
              <Activity className="h-3.5 w-3.5" />
              Overview
            </TabsTrigger>
            <TabsTrigger value="mirrors">
              <FolderSync className="h-3.5 w-3.5" />
              Mirrors
            </TabsTrigger>
            <TabsTrigger value="memberships">
              <Users className="h-3.5 w-3.5" />
              Members
            </TabsTrigger>
            <TabsTrigger value="settings">
              <Settings className="h-3.5 w-3.5" />
              Settings
            </TabsTrigger>
          </TabsList>

          <TabsContent value="overview">
            <OverviewPanel state={state} live={live} onRefresh={refresh} />
          </TabsContent>

          <TabsContent value="mirrors">
            <GroupsPanel
              groups={state.groups}
              activeWorkers={live.activeWorkers}
              onStateChange={(updated) => {
                setSnapshot({ state: updated, live });
                void refresh();
              }}
              onOpenCreateMirror={() => setCreateModal({ open: true, path: "", name: "" })}
              onRequestDestroy={(group) => setDestroyTarget(group)}
              onInspectGroup={(group) => setInspectTarget(group)}
            />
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

          <TabsContent value="settings">
            <SettingsPanel
              settings={state.settings}
              advertiseUrl={live.advertiseUrl}
              extensions={extensions}
              extensionBusy={extensionBusy}
              onSave={async (nextSettings) => {
                const refreshed = await saveSettings(nextSettings);
                setSnapshot(refreshed);
              }}
              onSetupExtensions={handleSetupExtensions}
              onOpenExtensionSettings={handleOpenExtensionSettings}
            />
          </TabsContent>
        </Tabs>
      </main>

      <CreateMirrorModal
        open={createModal.open}
        initialPath={createModal.path}
        initialName={createModal.name}
        onClose={() => setCreateModal({ open: false, path: "", name: "" })}
        onCreated={(updated, notice) => {
          setSnapshot({ state: updated, live });
          if (notice) setBanner(notice);
          void refresh();
        }}
      />

      <DestroyMirrorModal
        group={destroyTarget}
        onClose={() => setDestroyTarget(null)}
        onDestroyed={(updated, notice) => {
          setSnapshot({ state: updated, live });
          setBanner(notice);
          void refresh();
        }}
      />

      <MirrorInspectorModal
        group={inspectTarget}
        onClose={() => setInspectTarget(null)}
        onChanged={(msg) => {
          setBanner(msg);
          void refresh();
        }}
      />
    </div>
  );
}
