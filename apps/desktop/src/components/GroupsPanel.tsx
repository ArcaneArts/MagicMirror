import { useState } from "react";
import { FolderPlus, KeyRound, Layers, Link2, Plug, Trash2, Unplug } from "lucide-react";
import {
  CopyActionButton,
  EmptyState,
  FolderPickerInput,
  FormField,
  NoticeBanner,
  SectionCard,
} from "@/components/common";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select } from "@/components/ui/select";
import { connectMirror, createRepoInvite, disconnectMirror, shareFolder } from "@/lib/tauri";
import type { DesktopState, FolderMode, SyncGroup } from "@/lib/types";

interface GroupsPanelProps {
  groups: SyncGroup[];
  activeWorkers: string[];
  onStateChange: (state: DesktopState) => void;
  onOpenCreateMirror: () => void;
  onRequestDestroy: (group: SyncGroup) => void;
  onInspectGroup?: (group: SyncGroup) => void;
}

const MODE_LABELS: Record<FolderMode, string> = {
  "on-demand": "On-Demand",
  "full-sync": "Seed",
  seeder: "Seeder",
};

export function GroupsPanel({
  groups,
  activeWorkers,
  onStateChange,
  onOpenCreateMirror,
  onRequestDestroy,
  onInspectGroup,
}: GroupsPanelProps) {
  const [name, setName] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [mode, setMode] = useState<FolderMode>("full-sync");
  const [minCopies, setMinCopies] = useState(1);
  const [shareBusy, setShareBusy] = useState(false);

  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function handleShare(e: React.FormEvent) {
    e.preventDefault();
    if (!name.trim() || !rootPath.trim()) return;
    setShareBusy(true);
    setError(null);
    setNotice(null);
    try {
      const res = await shareFolder({
        name: name.trim(),
        rootPath: rootPath.trim(),
        mode,
        minIndependentCopies: Math.max(1, minCopies),
      });
      onStateChange(res.state);
      setName("");
      setRootPath("");
      await navigator.clipboard.writeText(res.readInviteKey);
      setNotice(`Created "${res.group.name}". Read key copied.`);
    } catch (err) {
      setError(String(err));
    } finally {
      setShareBusy(false);
    }
  }

  async function handleCopyInvite(group: SyncGroup, role: "read" | "write") {
    setError(null);
    try {
      const key = await createRepoInvite(group.repoId, role);
      await navigator.clipboard.writeText(key);
      setNotice(`Copied ${role} key for "${group.name}".`);
    } catch (err) {
      setError(String(err));
      throw err;
    }
  }

  async function handleToggleConnection(group: SyncGroup) {
    setError(null);
    try {
      const updated = group.disconnected
        ? await connectMirror(group.id)
        : await disconnectMirror(group.id);
      onStateChange(updated);
    } catch (err) {
      setError(String(err));
    }
  }

  return (
    <div className="space-y-3">
      {notice && <NoticeBanner tone="success" message={notice} onDismiss={() => setNotice(null)} />}
      {error && <NoticeBanner tone="error" message={error} onDismiss={() => setError(null)} />}

      <div className="flex items-center justify-between gap-2">
        <span className="text-xs font-semibold">Mirrors</span>
        <Button size="sm" variant="outline" onClick={onOpenCreateMirror}>
          <Link2 className="h-3.5 w-3.5" />
          Join with Key
        </Button>
      </div>

      {groups.length === 0 ? (
        <Card>
          <CardContent className="p-4">
            <EmptyState message="No mirrors yet." centered />
          </CardContent>
        </Card>
      ) : (
        <div className="space-y-2">
          {groups.map((group) => {
            const running = activeWorkers.includes(group.id);
            const isLocalHost = !group.remoteServer;
            return (
              <Card key={group.id}>
                <CardContent className="space-y-2 p-3">
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate text-xs font-semibold">{group.name}</span>
                      <Badge variant="outline">{MODE_LABELS[group.mode]}</Badge>
                      <Badge
                        variant={
                          group.disconnected
                            ? "warning"
                            : running || group.mode === "on-demand"
                              ? "success"
                              : "secondary"
                        }
                      >
                        {group.disconnected
                          ? "Disconnected"
                          : running
                            ? "Connected"
                            : group.mode === "on-demand"
                              ? "On-Demand"
                              : "Idle"}
                      </Badge>
                    </div>
                    <p className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">
                      {group.rootPath || group.finderMountPath}
                    </p>
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-1.5 border-t border-border/60 pt-2">
                    <div className="flex items-center gap-1">
                      {isLocalHost && (
                        <>
                          <CopyActionButton
                            label="Read Key"
                            onCopy={() => handleCopyInvite(group, "read")}
                          />
                          <CopyActionButton
                            label="Write Key"
                            icon={<KeyRound className="h-3 w-3" />}
                            onCopy={() => handleCopyInvite(group, "write")}
                          />
                        </>
                      )}
                    </div>

                    <div className="flex items-center gap-1">
                      {isLocalHost && onInspectGroup && (
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => onInspectGroup(group)}
                          title="Inspect copies, invites, and history"
                        >
                          <Layers className="h-3.5 w-3.5 text-muted-foreground hover:text-foreground" />
                        </Button>
                      )}
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={() => void handleToggleConnection(group)}
                      >
                        {group.disconnected ? (
                          <>
                            <Plug className="h-3 w-3 text-emerald-400" />
                            Connect
                          </>
                        ) : (
                          <>
                            <Unplug className="h-3 w-3 text-amber-300" />
                            Disconnect
                          </>
                        )}
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() => onRequestDestroy(group)}
                        title="Destroy mirror"
                      >
                        <Trash2 className="h-3.5 w-3.5 text-muted-foreground hover:text-destructive" />
                      </Button>
                    </div>
                  </div>
                </CardContent>
              </Card>
            );
          })}
        </div>
      )}

      <SectionCard
        title="Create Seed Mirror"
        icon={<FolderPlus className="h-3.5 w-3.5 text-primary" />}
      >
        <form onSubmit={handleShare} className="grid grid-cols-2 gap-2">
          <FormField id="group-name" label="Name">
            <Input
              id="group-name"
              placeholder="Folder name"
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </FormField>

          <FormField id="group-mode" label="Mode">
            <Select
              id="group-mode"
              value={mode}
              onChange={(e) => {
                const val = e.target.value;
                if (val === "full-sync" || val === "seeder") setMode(val);
              }}
            >
              <option value="full-sync">Seed Mirror</option>
              <option value="seeder">Headless Seeder</option>
            </Select>
          </FormField>

          <FormField id="group-root" label="Folder" className="col-span-2">
            <FolderPickerInput
              id="group-root"
              placeholder="~/Projects/MyFolder"
              value={rootPath}
              onChange={setRootPath}
              onPickBasename={(base) => {
                if (!name.trim()) setName(base);
              }}
            />
          </FormField>

          <div className="col-span-2 flex items-center justify-between gap-2">
            <Label htmlFor="group-copies">Min external copies</Label>
            <Input
              id="group-copies"
              type="number"
              min={1}
              max={5}
              value={minCopies}
              onChange={(e) => setMinCopies(Math.max(1, Number(e.target.value) || 1))}
              className="w-20 text-right tabular-nums"
            />
          </div>

          <div className="col-span-2 pt-1">
            <Button
              type="submit"
              size="sm"
              disabled={shareBusy || !name.trim() || !rootPath.trim()}
              className="w-full"
            >
              <FolderPlus className="h-3.5 w-3.5" />
              {shareBusy ? "Creating…" : "Create Seed Mirror"}
            </Button>
          </div>
        </form>
      </SectionCard>
    </div>
  );
}
