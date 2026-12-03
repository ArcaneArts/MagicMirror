import { useEffect, useState } from "react";
import { FolderOpen, Link2, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { joinRepository, pickFolder } from "@/lib/tauri";
import type { DesktopState, FolderMode } from "@/lib/types";

interface CreateMirrorModalProps {
  open: boolean;
  initialPath: string;
  initialName: string;
  onClose: () => void;
  onCreated: (state: DesktopState, notice?: string | null) => void;
}

export function CreateMirrorModal({
  open,
  initialPath,
  initialName,
  onClose,
  onCreated,
}: CreateMirrorModalProps) {
  const [name, setName] = useState(initialName);
  const [folderPath, setFolderPath] = useState(initialPath);
  const [inviteKey, setInviteKey] = useState("");
  const [mode, setMode] = useState<FolderMode>("on-demand");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setName(initialName);
      setFolderPath(initialPath);
      setInviteKey("");
      setMode("on-demand");
      setError(null);
    }
  }, [open, initialPath, initialName]);

  if (!open) return null;

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!inviteKey.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const res = await joinRepository({
        inviteKey: inviteKey.trim(),
        mode,
        destinationPath: folderPath.trim(),
        customName: name.trim(),
        deviceName: name.trim() || "Mac",
        principal: "owner",
      });
      onCreated(res.state, res.finderNotice);
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs">
      <div className="w-full max-w-sm rounded-lg border bg-card p-4 shadow-xl">
        <div className="mb-3 flex items-center justify-between">
          <h2 className="flex items-center gap-1.5 text-sm font-semibold">
            <Link2 className="h-4 w-4 text-primary" />
            Create Mirror
          </h2>
          <Button size="icon" variant="ghost" onClick={onClose}>
            <X className="h-3.5 w-3.5" />
          </Button>
        </div>

        {error && (
          <div className="mb-2.5 rounded-md border border-destructive/40 bg-destructive/15 p-2 text-[11px] text-red-300">
            {error}
          </div>
        )}

        <form onSubmit={handleSubmit} className="space-y-2.5">
          <div className="space-y-1">
            <Label htmlFor="cm-key">Key</Label>
            <Input
              id="cm-key"
              autoFocus
              placeholder="mm1:..."
              value={inviteKey}
              onChange={(e) => setInviteKey(e.target.value)}
              className="font-mono"
            />
          </div>

          <div className="space-y-1">
            <Label htmlFor="cm-name">Name</Label>
            <Input
              id="cm-name"
              placeholder="Folder name"
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </div>

          <div className="space-y-1">
            <Label htmlFor="cm-path">Folder</Label>
            <div className="flex gap-1.5">
              <Input
                id="cm-path"
                value={folderPath}
                onChange={(e) => setFolderPath(e.target.value)}
                className="font-mono"
              />
              <Button
                type="button"
                variant="outline"
                onClick={async () => {
                  const chosen = await pickFolder();
                  if (chosen) {
                    setFolderPath(chosen);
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

          <div className="space-y-1">
            <Label htmlFor="cm-mode">Mode</Label>
            <select
              id="cm-mode"
              value={mode}
              onChange={(e) => setMode(e.target.value as FolderMode)}
              className="flex h-8 w-full rounded-md border border-input bg-background/60 px-2 text-xs"
            >
              <option value="on-demand">On-Demand (Cloud Placeholders)</option>
              <option value="full-sync">Full Sync</option>
            </select>
          </div>

          <div className="flex justify-end gap-2 pt-2">
            <Button type="button" variant="ghost" onClick={onClose} disabled={busy}>
              Cancel
            </Button>
            <Button type="submit" disabled={busy || !inviteKey.trim()}>
              {busy ? "Connecting…" : "Save"}
            </Button>
          </div>
        </form>
      </div>
    </div>
  );
}
