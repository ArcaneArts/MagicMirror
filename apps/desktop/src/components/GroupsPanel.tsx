import { useState } from "react";
import { FolderPlus, HardDrive, Layers, Trash2 } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import type { FolderMode, SyncGroup } from "@/lib/types";

interface GroupsPanelProps {
  groups: SyncGroup[];
  onUpsert: (group: SyncGroup) => Promise<void>;
  onRemove: (id: string) => Promise<void>;
}

const MODE_LABELS: Record<FolderMode, string> = {
  "on-demand": "On-Demand (Phantom)",
  "full-sync": "Full Sync (Keep Downloaded)",
  seeder: "Headless Seeder",
};

export function GroupsPanel({ groups, onUpsert, onRemove }: GroupsPanelProps) {
  const [name, setName] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [mode, setMode] = useState<FolderMode>("on-demand");
  const [minCopies, setMinCopies] = useState(1);
  const [busy, setBusy] = useState(false);

  async function handleCreate(e: React.FormEvent) {
    e.preventDefault();
    if (!name.trim() || !rootPath.trim()) return;
    setBusy(true);
    try {
      const slug = name
        .trim()
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/(^-|-$)/g, "");
      await onUpsert({
        id: `grp-${slug || Date.now()}`,
        name: name.trim(),
        rootPath: rootPath.trim(),
        mode,
        backends: ["Local Peer", "MinIO / S3"],
        minIndependentCopies: Math.max(1, minCopies),
        enabled: true,
      });
      setName("");
      setRootPath("");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-3">
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <Layers className="h-3.5 w-3.5 text-primary" />
            Sync Groups &amp; Collection Policies
          </CardTitle>
          <CardDescription>
            Configure per-folder materialization mode and the minimum independent copies required
            before offload.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2">
          {groups.length === 0 ? (
            <p className="text-[11px] text-muted-foreground">No sync groups configured.</p>
          ) : (
            groups.map((group) => (
              <div
                key={group.id}
                className="space-y-2 rounded-md border bg-background/40 p-2.5"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="min-w-0">
                    <div className="flex items-center gap-1.5">
                      <span className="truncate text-xs font-medium">{group.name}</span>
                      <Badge variant="default">{MODE_LABELS[group.mode]}</Badge>
                    </div>
                    <p className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">
                      {group.rootPath}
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
                    {group.backends.join(" + ")}
                  </span>
                  <span>
                    Offload floor: ≥{group.minIndependentCopies} independent{" "}
                    {group.minIndependentCopies === 1 ? "copy" : "copies"}
                  </span>
                </div>
              </div>
            ))
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>Add Sync Group</CardTitle>
          <CardDescription>
            Hard safety floor prevents setting offload replication below 1 independent copy.
          </CardDescription>
        </CardHeader>
        <CardContent>
          <form onSubmit={handleCreate} className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="group-name">Group Name</Label>
              <Input
                id="group-name"
                placeholder="Repositories"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="group-mode">Materialization Mode</Label>
              <select
                id="group-mode"
                value={mode}
                onChange={(e) => setMode(e.target.value as FolderMode)}
                className="flex h-8 w-full rounded-md border border-input bg-background/60 px-2 text-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              >
                <option value="on-demand">On-Demand (Phantom)</option>
                <option value="full-sync">Full Sync</option>
                <option value="seeder">Headless Seeder</option>
              </select>
            </div>
            <div className="col-span-2 space-y-1">
              <Label htmlFor="group-root">Local Folder Path</Label>
              <Input
                id="group-root"
                placeholder="~/development/workspace"
                value={rootPath}
                onChange={(e) => setRootPath(e.target.value)}
              />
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
                disabled={busy || !name.trim() || !rootPath.trim()}
                className="w-full"
              >
                <FolderPlus className="h-3.5 w-3.5" />
                Create Sync Group
              </Button>
            </div>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}
