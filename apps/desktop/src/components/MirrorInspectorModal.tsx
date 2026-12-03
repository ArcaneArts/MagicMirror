import { useCallback, useEffect, useState } from "react";
import { Cloud, History, KeyRound, Layers, RefreshCw, RotateCcw, Trash2 } from "lucide-react";
import { EmptyState, ListRow, ModalDialog, NoticeBanner } from "@/components/common";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { formatBytes } from "@/lib/format";
import {
  getRepoAvailability,
  getRepoHistory,
  listRepoInvites,
  restoreFileRevision,
  revokeRepoInvite,
} from "@/lib/tauri";
import type {
  HistoryEntry,
  InviteRecord,
  RepoAvailability,
  SyncGroup,
} from "@/lib/types";

interface MirrorInspectorModalProps {
  group: SyncGroup | null;
  onClose: () => void;
  onChanged: (notice: string) => void;
}

export function MirrorInspectorModal({ group, onClose, onChanged }: MirrorInspectorModalProps) {
  const [tab, setTab] = useState("availability");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const [availability, setAvailability] = useState<RepoAvailability | null>(null);
  const [invites, setInvites] = useState<InviteRecord[]>([]);
  const [history, setHistory] = useState<HistoryEntry[]>([]);
  const [pathFilter, setPathFilter] = useState("");

  const loadAll = useCallback(async () => {
    if (!group) return;
    setLoading(true);
    setError(null);
    try {
      const [avail, inv, hist] = await Promise.all([
        getRepoAvailability(group.repoId),
        listRepoInvites(group.repoId),
        getRepoHistory(group.repoId, pathFilter.trim() || undefined),
      ]);
      setAvailability(avail);
      setInvites(inv);
      setHistory(hist.entries.filter((e) => e.manifest !== null && e.manifest !== undefined));
    } catch (err) {
      setError(String(err));
    } finally {
      setLoading(false);
    }
  }, [group, pathFilter]);

  useEffect(() => {
    if (group) {
      setNotice(null);
      setError(null);
      void loadAll();
    }
  }, [group, loadAll]);

  if (!group) return null;
  const target = group;

  async function handleRevoke(code: string) {
    setError(null);
    try {
      await revokeRepoInvite(target.repoId, code);
      setNotice("Invite revoked.");
      onChanged(`Revoked invite for "${target.name}".`);
      await loadAll();
    } catch (err) {
      setError(String(err));
    }
  }

  async function handleRestore(entry: HistoryEntry) {
    setError(null);
    try {
      await restoreFileRevision(target.repoId, entry.path, entry.revision);
      setNotice(`Restored "${entry.path}".`);
      onChanged(`Restored "${entry.path}" from revision ${entry.revision.slice(0, 8)}.`);
      await loadAll();
    } catch (err) {
      setError(String(err));
    }
  }

  return (
    <ModalDialog
      open
      title={target.name}
      subtitle={target.rootPath || target.finderMountPath}
      icon={<Layers className="h-4 w-4 text-primary" />}
      onClose={onClose}
      footer={
        <div className="flex w-full items-center justify-between">
          <Button
            type="button"
            size="sm"
            variant="ghost"
            disabled={loading}
            onClick={() => void loadAll()}
          >
            <RefreshCw className={`h-3 w-3 ${loading ? "animate-spin" : ""}`} />
            Refresh
          </Button>
          <Button type="button" size="sm" variant="outline" onClick={onClose}>
            Done
          </Button>
        </div>
      }
    >
      {notice && (
        <NoticeBanner tone="success" message={notice} onDismiss={() => setNotice(null)} className="mb-2" />
      )}
      {error && (
        <NoticeBanner tone="error" message={error} onDismiss={() => setError(null)} className="mb-2" />
      )}

      <Tabs value={tab} onValueChange={setTab} className="w-full">
        <TabsList>
          <TabsTrigger value="availability">
            <Cloud className="h-3 w-3" />
            Copies
          </TabsTrigger>
          <TabsTrigger value="invites">
            <KeyRound className="h-3 w-3" />
            Invites ({invites.length})
          </TabsTrigger>
          <TabsTrigger value="history">
            <History className="h-3 w-3" />
            History
          </TabsTrigger>
        </TabsList>

        <TabsContent value="availability" className="max-h-60 space-y-1.5 overflow-y-auto pt-2">
          {!availability || availability.items.length === 0 ? (
            <EmptyState message="No files indexed yet." centered />
          ) : (
            availability.items.map((item) => (
              <ListRow
                key={item.revision}
                title={<span className="font-mono text-[11px]">{item.path}</span>}
                subtitle={
                  item.peers.length > 0 ? `Peers: ${item.peers.join(", ")}` : "No online peers"
                }
                badges={
                  <>
                    <Badge variant={item.peers.length > 0 ? "success" : "warning"}>
                      {item.peers.length} peer{item.peers.length === 1 ? "" : "s"}
                    </Badge>
                    {item.cloud && <Badge variant="default">Cloud</Badge>}
                  </>
                }
                actions={
                  <span className="text-[10px] text-muted-foreground tabular-nums">
                    {formatBytes(item.size)}
                  </span>
                }
              />
            ))
          )}
        </TabsContent>

        <TabsContent value="invites" className="max-h-60 space-y-1.5 overflow-y-auto pt-2">
          {invites.length === 0 ? (
            <EmptyState message="No active invite keys." centered />
          ) : (
            invites.map((inv) => (
              <ListRow
                key={inv.code}
                title={<span className="font-mono text-[11px]">{inv.code.slice(0, 12)}…</span>}
                subtitle={`${inv.uses}/${inv.maxUses} uses`}
                badges={<Badge variant="secondary">{inv.role}</Badge>}
                actions={
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    onClick={() => void handleRevoke(inv.code)}
                    title="Revoke invite"
                  >
                    <Trash2 className="h-3.5 w-3.5 text-muted-foreground hover:text-destructive" />
                  </Button>
                }
              />
            ))
          )}
        </TabsContent>

        <TabsContent value="history" className="space-y-2 pt-2">
          <Input
            placeholder="Filter by path…"
            value={pathFilter}
            onChange={(e) => setPathFilter(e.target.value)}
            className="h-7 text-xs"
          />
          <div className="max-h-48 space-y-1.5 overflow-y-auto">
            {history.length === 0 ? (
              <EmptyState message="No revisions found." centered />
            ) : (
              history.slice(0, 25).map((entry) => (
                <ListRow
                  key={entry.revision}
                  title={<span className="font-mono text-[11px]">{entry.path}</span>}
                  subtitle={`${entry.revision.slice(0, 8)} · ${entry.origin} · ${formatBytes(entry.manifest?.size ?? 0)}`}
                  actions={
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onClick={() => void handleRestore(entry)}
                      title="Restore this version"
                    >
                      <RotateCcw className="h-3 w-3" />
                      Restore
                    </Button>
                  }
                />
              ))
            )}
          </div>
        </TabsContent>
      </Tabs>
    </ModalDialog>
  );
}
