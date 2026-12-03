import { useState } from "react";
import { AlertTriangle, Download, Trash2, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { destroyMirrorDelete, destroyMirrorMaterialize } from "@/lib/tauri";
import type { DesktopState, SyncGroup } from "@/lib/types";

interface DestroyMirrorModalProps {
  group: SyncGroup | null;
  onClose: () => void;
  onDestroyed: (state: DesktopState, notice: string) => void;
}

export function DestroyMirrorModal({ group, onClose, onDestroyed }: DestroyMirrorModalProps) {
  const [busyMode, setBusyMode] = useState<"materialize" | "delete" | null>(null);
  const [error, setError] = useState<string | null>(null);

  if (!group) return null;
  const target = group;

  async function handleMaterialize() {
    setBusyMode("materialize");
    setError(null);
    try {
      const res = await destroyMirrorMaterialize(target.id);
      const skipped =
        res.report.unavailable.length > 0
          ? ` (${res.report.unavailable.length} unavailable)`
          : "";
      onDestroyed(
        res.state,
        `Removed "${target.name}" and kept local files (${res.report.downloaded} downloaded, ${res.report.alreadyPresent} already local${skipped}).`,
      );
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusyMode(null);
    }
  }

  async function handleDelete() {
    setBusyMode("delete");
    setError(null);
    try {
      const next = await destroyMirrorDelete(target.id);
      onDestroyed(next, `Disconnected and deleted local mirror "${target.name}". Peers unaffected.`);
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusyMode(null);
    }
  }

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs">
      <div className="w-full max-w-sm rounded-lg border bg-card p-4 shadow-xl">
        <div className="mb-2 flex items-center justify-between">
          <h2 className="flex items-center gap-1.5 text-sm font-semibold text-red-400">
            <AlertTriangle className="h-4 w-4" />
            Destroy “{target.name}”
          </h2>
          <Button size="icon" variant="ghost" onClick={onClose} disabled={busyMode !== null}>
            <X className="h-3.5 w-3.5" />
          </Button>
        </div>

        <p className="mb-3 truncate font-mono text-[11px] text-muted-foreground">
          {target.rootPath || target.finderMountPath}
        </p>

        {error && (
          <div className="mb-3 rounded-md border border-destructive/40 bg-destructive/15 p-2 text-[11px] text-red-300">
            {error}
          </div>
        )}

        <div className="space-y-2">
          <button
            type="button"
            disabled={busyMode !== null}
            onClick={() => void handleMaterialize()}
            className="flex w-full items-start gap-2.5 rounded-md border bg-background/50 p-3 text-left transition-colors hover:bg-accent disabled:opacity-50 cursor-pointer"
          >
            <Download className="mt-0.5 h-4 w-4 shrink-0 text-primary" />
            <div>
              <div className="text-xs font-semibold">
                {busyMode === "materialize"
                  ? "Downloading remaining files…"
                  : "Materialize & Remove Connection"}
              </div>
              <div className="mt-0.5 text-[11px] text-muted-foreground">
                Downloads everything available from peers, removes the mirror, and keeps your local
                files. Peers are unaffected.
              </div>
            </div>
          </button>

          <button
            type="button"
            disabled={busyMode !== null}
            onClick={() => void handleDelete()}
            className="flex w-full items-start gap-2.5 rounded-md border border-destructive/40 bg-destructive/10 p-3 text-left transition-colors hover:bg-destructive/20 disabled:opacity-50 cursor-pointer"
          >
            <Trash2 className="mt-0.5 h-4 w-4 shrink-0 text-destructive" />
            <div>
              <div className="text-xs font-semibold text-red-300">
                {busyMode === "delete" ? "Disconnecting & deleting…" : "Disconnect & Delete"}
              </div>
              <div className="mt-0.5 text-[11px] text-muted-foreground">
                Disconnects first so peers are unaffected, then deletes the local folder.
              </div>
            </div>
          </button>
        </div>

        <div className="mt-3 flex justify-end">
          <Button variant="ghost" size="sm" onClick={onClose} disabled={busyMode !== null}>
            Cancel
          </Button>
        </div>
      </div>
    </div>
  );
}
