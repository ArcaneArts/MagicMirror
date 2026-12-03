import { useState } from "react";
import {
  Check,
  Copy,
  FolderOpen,
  FolderPlus,
  KeyRound,
  Link2,
  Plug,
  Trash2,
  Unplug,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  connectMirror,
  createRepoInvite,
  disconnectMirror,
  pickFolder,
  shareFolder,
} from "@/lib/tauri";
import type { DesktopState, FolderMode, SyncGroup } from "@/lib/types";

interface GroupsPanelProps {
  groups: SyncGroup[];
  activeWorkers: string[];
  onStateChange: (state: DesktopState) => void;
  onOpenCreateMirror: () => void;
  onRequestDestroy: (group: SyncGroup) => void;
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
}: GroupsPanelProps) {
  const [name, setName] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [mode, setMode] = useState<FolderMode>("full-sync");
  const [minCopies, setMinCopies] = useState(1);
  const [shareBusy, setShareBusy] = useState(false);

  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  async function copyText(text: string, tag: string) {
    await navigator.clipboard.writeText(text);
    setCopiedId(tag);
    window.setTimeout(() => setCopiedId((curr) => (curr === tag ? null : curr)), 2000);
  }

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
      await copyText(res.readInviteKey, "new-share");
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
      await copyText(key, `${group.id}-${role}`);
      setNotice(`Copied ${role} key for "${group.name}".`);
    } catch (err) {
      setError(String(err));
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
      {notice && (
        <div className="rounded-md border border-emerald-500/30 bg-emerald-500/10 p-2 text-[11px] text-emerald-300">
          {notice}
        </div>
      )}
      {error && (
        <div className="rounded-md border border-destructive/40 bg-destructive/15 p-2 text-[11px] text-red-300">
          {error}
        </div>
      )}

      <div className="flex items-center justify-between gap-2">
        <span className="text-xs font-semibold">Mirrors</span>
        <Button size="sm" variant="outline" onClick={onOpenCreateMirror}>
          <Link2 className="h-3.5 w-3.5" />
          Join with Key
        </Button>
      </div>

      {groups.length === 0 ? (
        <Card>
          <CardContent className="p-4 text-center text-xs text-muted-foreground">
            No mirrors yet.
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
                  <div className="flex items-start justify-between gap-2">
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
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-1.5 border-t border-border/60 pt-2">
                    <div className="flex items-center gap-1">
                      {isLocalHost && (
                        <>
                          <Button
                            size="sm"
                            variant="outline"
                            onClick={() => void handleCopyInvite(group, "read")}
                          >
                            {copiedId === `${group.id}-read` ? (
                              <Check className="h-3 w-3 text-emerald-400" />
                            ) : (
                              <Copy className="h-3 w-3" />
                            )}
                            Read Key
                          </Button>
                          <Button
                            size="sm"
                            variant="outline"
                            onClick={() => void handleCopyInvite(group, "write")}
                          >
                            {copiedId === `${group.id}-write` ? (
                              <Check className="h-3 w-3 text-emerald-400" />
                            ) : (
                              <KeyRound className="h-3 w-3" />
                            )}
                            Write Key
                          </Button>
                        </>
                      )}
                    </div>

                    <div className="flex items-center gap-1">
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

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <FolderPlus className="h-3.5 w-3.5 text-primary" />
            Create Seed Mirror
          </CardTitle>
        </CardHeader>
        <CardContent>
          <form onSubmit={handleShare} className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="group-name">Name</Label>
              <Input
                id="group-name"
                placeholder="Folder name"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="group-mode">Mode</Label>
              <select
                id="group-mode"
                value={mode}
                onChange={(e) => setMode(e.target.value as FolderMode)}
                className="flex h-8 w-full rounded-md border border-input bg-background/60 px-2 text-xs"
              >
                <option value="full-sync">Seed Mirror</option>
                <option value="seeder">Headless Seeder</option>
              </select>
            </div>
            <div className="col-span-2 space-y-1">
              <Label htmlFor="group-root">Folder</Label>
              <div className="flex gap-1.5">
                <Input
                  id="group-root"
                  placeholder="~/Projects/MyFolder"
                  value={rootPath}
                  onChange={(e) => setRootPath(e.target.value)}
                />
                <Button
                  type="button"
                  variant="outline"
                  onClick={async () => {
                    const chosen = await pickFolder();
                    if (chosen) {
                      setRootPath(chosen);
                      if (!name.trim()) {
                        const base = chosen.split("/").filter(Boolean).pop();
                        if (base) setName(base);
                      }
                    }
                  }}
                >
                  <FolderOpen className="h-3.5 w-3.5" />
                </Button>
              </div>
            </div>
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
        </CardContent>
      </Card>
    </div>
  );
}
