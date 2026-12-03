import { useState } from "react";
import {
  Check,
  Copy,
  FolderOpen,
  FolderPlus,
  HardDrive,
  KeyRound,
  Layers,
  Link2,
  Trash2,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import {
  createRepoInvite,
  joinRepository,
  pickFolder,
  shareFolder,
} from "@/lib/tauri";
import type { DesktopState, FolderMode, SyncGroup } from "@/lib/types";

interface GroupsPanelProps {
  groups: SyncGroup[];
  activeWorkers: string[];
  onStateChange: (state: DesktopState) => void;
  onUpsert: (group: SyncGroup) => Promise<void>;
  onRemove: (id: string) => Promise<void>;
}

const MODE_LABELS: Record<FolderMode, string> = {
  "on-demand": "On-Demand (Finder Cloud)",
  "full-sync": "Full Sync",
  seeder: "Headless Seeder",
};

export function GroupsPanel({
  groups,
  activeWorkers,
  onStateChange,
  onUpsert,
  onRemove,
}: GroupsPanelProps) {
  const [name, setName] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [mode, setMode] = useState<FolderMode>("full-sync");
  const [minCopies, setMinCopies] = useState(1);
  const [shareBusy, setShareBusy] = useState(false);

  const [inviteKey, setInviteKey] = useState("");
  const [joinMode, setJoinMode] = useState<FolderMode>("on-demand");
  const [joinDest, setJoinDest] = useState("");
  const [joinDeviceName, setJoinDeviceName] = useState("My Mac");
  const [joinPrincipal, setJoinPrincipal] = useState("cyberpwn");
  const [joinBusy, setJoinBusy] = useState(false);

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
      setNotice(
        `Shared "${res.group.name}" and started syncing. Read-Only invite key copied to clipboard!`,
      );
    } catch (err) {
      setError(String(err));
    } finally {
      setShareBusy(false);
    }
  }

  async function handleJoin(e: React.FormEvent) {
    e.preventDefault();
    if (!inviteKey.trim()) return;
    if (joinMode !== "on-demand" && !joinDest.trim()) {
      setError("Choose a destination folder for Full Sync mode.");
      return;
    }
    setJoinBusy(true);
    setError(null);
    setNotice(null);
    try {
      const res = await joinRepository({
        inviteKey: inviteKey.trim(),
        mode: joinMode,
        destinationPath: joinDest.trim(),
        deviceName: joinDeviceName.trim() || "Mac",
        principal: joinPrincipal.trim() || "member",
      });
      onStateChange(res.state);
      setInviteKey("");
      setJoinDest("");
      setNotice(res.finderNotice || `Joined "${res.group.name}" and started syncing.`);
    } catch (err) {
      setError(String(err));
    } finally {
      setJoinBusy(false);
    }
  }

  async function handleCopyInvite(group: SyncGroup, role: "read" | "write") {
    setError(null);
    try {
      const key = await createRepoInvite(group.repoId, role);
      await copyText(key, `${group.id}-${role}`);
      setNotice(`Copied ${role === "read" ? "Read-Only (On-Demand)" : "Read-Write"} invite key for ${group.name}.`);
    } catch (err) {
      setError(String(err));
    }
  }

  return (
    <div className="space-y-3">
      {notice && (
        <div className="rounded-md border border-emerald-500/30 bg-emerald-500/10 p-2.5 text-[11px] text-emerald-300">
          {notice}
        </div>
      )}
      {error && (
        <div className="rounded-md border border-destructive/40 bg-destructive/15 p-2.5 text-[11px] text-red-300">
          {error}
        </div>
      )}

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <Layers className="h-3.5 w-3.5 text-primary" />
            Repositories &amp; Sync Groups
          </CardTitle>
          <CardDescription>
            Share any folder to get a Resilio-style <span className="font-mono">mm1:</span> invite
            key, or toggle workers live.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2">
          {groups.length === 0 ? (
            <p className="text-[11px] text-muted-foreground">
              No repositories yet. Share a local folder or paste an invite key below.
            </p>
          ) : (
            groups.map((group) => {
              const running = activeWorkers.includes(group.id);
              const isLocalHost = !group.remoteServer;
              return (
                <div
                  key={group.id}
                  className="space-y-2 rounded-md border bg-background/40 p-2.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="truncate text-xs font-medium">{group.name}</span>
                        <Badge variant="default">{MODE_LABELS[group.mode]}</Badge>
                        <Badge variant={running ? "success" : "secondary"}>
                          {running
                            ? "Worker live"
                            : group.mode === "on-demand"
                              ? "Finder Cloud"
                              : "Stopped"}
                        </Badge>
                      </div>
                      <p className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">
                        {group.rootPath || `Finder CloudStorage (${group.repoId})`}
                      </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      <Switch
                        checked={group.enabled}
                        onCheckedChange={(checked) => onUpsert({ ...group, enabled: checked })}
                        aria-label={`Toggle ${group.name}`}
                      />
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() => onRemove(group.id)}
                        title="Remove group"
                      >
                        <Trash2 className="h-3 w-3 text-muted-foreground hover:text-destructive" />
                      </Button>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center justify-between gap-1.5 border-t border-border/60 pt-1.5 text-[10px] text-muted-foreground">
                    <span className="inline-flex items-center gap-1">
                      <HardDrive className="h-3 w-3" />
                      {group.backends.join(" + ")} · ≥{group.minIndependentCopies} copy
                    </span>
                    {isLocalHost && (
                      <div className="flex items-center gap-1">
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
                      </div>
                    )}
                  </div>
                </div>
              );
            })
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <FolderPlus className="h-3.5 w-3.5 text-primary" />
            Share Local Folder as Repository
          </CardTitle>
          <CardDescription>
            Mark any folder on this Mac as a repository, start seeding it, and copy a join key for
            another computer.
          </CardDescription>
        </CardHeader>
        <CardContent>
          <form onSubmit={handleShare} className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="group-name">Repository Name</Label>
              <Input
                id="group-name"
                placeholder="Workspace Repos"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="group-mode">Local Mode</Label>
              <select
                id="group-mode"
                value={mode}
                onChange={(e) => setMode(e.target.value as FolderMode)}
                className="flex h-8 w-full rounded-md border border-input bg-background/60 px-2 text-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              >
                <option value="full-sync">Full Sync (Seeder)</option>
                <option value="seeder">Headless Seeder</option>
              </select>
            </div>
            <div className="col-span-2 space-y-1">
              <Label htmlFor="group-root">Local Folder Path</Label>
              <div className="flex gap-1.5">
                <Input
                  id="group-root"
                  placeholder="~/development/workspace"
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
                  Browse
                </Button>
              </div>
            </div>
            <div className="col-span-2 flex items-center justify-between gap-2">
              <Label htmlFor="group-copies">Minimum independent external copies</Label>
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
                {shareBusy ? "Starting Repository…" : "Share Folder & Copy Invite Key"}
              </Button>
            </div>
          </form>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <Link2 className="h-3.5 w-3.5 text-primary" />
            Join Remote Repository via Key
          </CardTitle>
          <CardDescription>
            Paste an <span className="font-mono">mm1:</span> key from another computer. Choose
            On-Demand for Finder cloud download icons, or Full Sync for a local folder.
          </CardDescription>
        </CardHeader>
        <CardContent>
          <form onSubmit={handleJoin} className="grid grid-cols-2 gap-2">
            <div className="col-span-2 space-y-1">
              <Label htmlFor="join-key">Invite Key (mm1:…)</Label>
              <Input
                id="join-key"
                placeholder="mm1:eyJzZXJ2ZXIiOi..."
                value={inviteKey}
                onChange={(e) => setInviteKey(e.target.value)}
                className="font-mono"
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="join-mode">Sync Mode on This Mac</Label>
              <select
                id="join-mode"
                value={joinMode}
                onChange={(e) => setJoinMode(e.target.value as FolderMode)}
                className="flex h-8 w-full rounded-md border border-input bg-background/60 px-2 text-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              >
                <option value="on-demand">On-Demand (Finder Cloud Icons)</option>
                <option value="full-sync">Full Sync (Local Folder)</option>
              </select>
            </div>
            <div className="space-y-1">
              <Label htmlFor="join-device">This Device Name</Label>
              <Input
                id="join-device"
                value={joinDeviceName}
                onChange={(e) => setJoinDeviceName(e.target.value)}
              />
            </div>
            {joinMode !== "on-demand" && (
              <div className="col-span-2 space-y-1">
                <Label htmlFor="join-dest">Local Destination Folder</Label>
                <div className="flex gap-1.5">
                  <Input
                    id="join-dest"
                    placeholder="~/Mirror/SyncedRepo"
                    value={joinDest}
                    onChange={(e) => setJoinDest(e.target.value)}
                  />
                  <Button
                    type="button"
                    variant="outline"
                    onClick={async () => {
                      const chosen = await pickFolder();
                      if (chosen) setJoinDest(chosen);
                    }}
                  >
                    <FolderOpen className="h-3.5 w-3.5" />
                    Browse
                  </Button>
                </div>
              </div>
            )}
            <div className="col-span-2 space-y-1">
              <Label htmlFor="join-principal">Person / Identity</Label>
              <Input
                id="join-principal"
                value={joinPrincipal}
                onChange={(e) => setJoinPrincipal(e.target.value)}
              />
            </div>
            <div className="col-span-2 pt-1">
              <Button
                type="submit"
                size="sm"
                variant="secondary"
                disabled={joinBusy || !inviteKey.trim()}
                className="w-full"
              >
                <Link2 className="h-3.5 w-3.5" />
                {joinBusy ? "Joining Repository…" : "Join Repository"}
              </Button>
            </div>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}
