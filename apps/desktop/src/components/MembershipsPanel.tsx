import { useCallback, useEffect, useState } from "react";
import { Plus, RefreshCw, Shield, Trash2, UserCheck, UserX } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { listLiveMembers, updateLiveMember } from "@/lib/tauri";
import type { LiveMemberView, MemberRole, Membership, SyncGroup } from "@/lib/types";

interface MembershipsPanelProps {
  memberships: Membership[];
  groups: SyncGroup[];
  onUpsert: (member: Membership) => Promise<void>;
  onRemove: (id: string) => Promise<void>;
}

export function MembershipsPanel({
  memberships,
  groups,
  onUpsert,
  onRemove,
}: MembershipsPanelProps) {
  const localRepos = groups.filter((g) => !g.remoteServer);
  const [selectedRepo, setSelectedRepo] = useState<string>(localRepos[0]?.repoId || "default");
  const [liveMembers, setLiveMembers] = useState<LiveMemberView[]>([]);
  const [loadingLive, setLoadingLive] = useState(false);

  const [deviceId, setDeviceId] = useState("");
  const [principal, setPrincipal] = useState("cyberpwn");
  const [deviceName, setDeviceName] = useState("");
  const [role, setRole] = useState<MemberRole>("write");
  const [peerUrl, setPeerUrl] = useState("");
  const [busy, setBusy] = useState(false);

  const refreshLive = useCallback(async () => {
    setLoadingLive(true);
    try {
      setLiveMembers(await listLiveMembers(selectedRepo || "default"));
    } catch {
      setLiveMembers([]);
    } finally {
      setLoadingLive(false);
    }
  }, [selectedRepo]);

  useEffect(() => {
    void refreshLive();
  }, [refreshLive]);

  async function handleAdd(e: React.FormEvent) {
    e.preventDefault();
    const id = deviceId
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9-]/g, "-");
    if (!id || !principal.trim()) return;
    setBusy(true);
    try {
      await onUpsert({
        id,
        principal: principal.trim(),
        deviceName: deviceName.trim() || id,
        role,
        peerUrl: role === "read" ? "" : peerUrl.trim(),
        status: "active",
      });
      setDeviceId("");
      setDeviceName("");
      setPeerUrl("");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-3">
      <Card>
        <CardHeader>
          <div className="flex items-center justify-between gap-2">
            <CardTitle className="flex items-center gap-1.5">
              <Shield className="h-3.5 w-3.5 text-primary" />
              Devices
            </CardTitle>
            <div className="flex items-center gap-1.5">
              <select
                value={selectedRepo}
                onChange={(e) => setSelectedRepo(e.target.value)}
                className="h-7 rounded-md border border-input bg-background/60 px-2 text-[11px]"
              >
                <option value="default">default</option>
                {localRepos.map((g) => (
                  <option key={g.id} value={g.repoId}>
                    {g.name}
                  </option>
                ))}
              </select>
              <Button size="icon" variant="ghost" onClick={() => void refreshLive()}>
                <RefreshCw className={`h-3.5 w-3.5 ${loadingLive ? "animate-spin" : ""}`} />
              </Button>
            </div>
          </div>
        </CardHeader>
        <CardContent className="space-y-2">
          {liveMembers.length === 0 ? (
            <p className="text-[11px] text-muted-foreground">No devices enrolled.</p>
          ) : (
            liveMembers.map((m) => (
              <div
                key={m.id}
                className="flex items-center justify-between gap-2 rounded-md border bg-background/40 p-2.5"
              >
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="truncate text-xs font-medium">{m.deviceName || m.id}</span>
                    <Badge variant={m.revoked ? "destructive" : "success"}>
                      {m.revoked ? "revoked" : m.role}
                    </Badge>
                  </div>
                  <p className="mt-0.5 truncate text-[10px] text-muted-foreground">
                    {m.principal || "member"}
                    {m.peer ? ` · ${m.peer}` : ""}
                  </p>
                </div>
                <Button
                  size="sm"
                  variant="outline"
                  onClick={async () => {
                    await updateLiveMember(selectedRepo, m.id, undefined, !m.revoked);
                    await refreshLive();
                  }}
                >
                  {m.revoked ? <UserCheck className="h-3 w-3" /> : <UserX className="h-3 w-3" />}
                </Button>
              </div>
            ))
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>Add Device</CardTitle>
        </CardHeader>
        <CardContent className="space-y-2">
          {memberships.map((member) => (
            <div
              key={member.id}
              className="flex items-center justify-between gap-2 rounded-md border bg-background/40 p-2"
            >
              <div className="min-w-0">
                <div className="flex items-center gap-1.5">
                  <span className="truncate text-xs font-medium">{member.deviceName}</span>
                  <Badge variant="secondary">{member.role}</Badge>
                </div>
                <p className="truncate text-[10px] text-muted-foreground">{member.principal}</p>
              </div>
              <Button size="sm" variant="ghost" onClick={() => onRemove(member.id)}>
                <Trash2 className="h-3 w-3 text-muted-foreground hover:text-destructive" />
              </Button>
            </div>
          ))}

          <form onSubmit={handleAdd} className="grid grid-cols-2 gap-2 pt-1">
            <div className="space-y-1">
              <Label htmlFor="member-id">ID</Label>
              <Input
                id="member-id"
                placeholder="studio-mac"
                value={deviceId}
                onChange={(e) => setDeviceId(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="member-principal">User</Label>
              <Input
                id="member-principal"
                value={principal}
                onChange={(e) => setPrincipal(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="member-name">Name</Label>
              <Input
                id="member-name"
                placeholder="Mac Studio"
                value={deviceName}
                onChange={(e) => setDeviceName(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="member-role">Role</Label>
              <select
                id="member-role"
                value={role}
                onChange={(e) => setRole(e.target.value as MemberRole)}
                className="flex h-8 w-full rounded-md border border-input bg-background/60 px-2 text-xs"
              >
                <option value="read">Read</option>
                <option value="write">Write</option>
                <option value="admin">Admin</option>
              </select>
            </div>
            <div className="col-span-2 pt-1">
              <Button type="submit" size="sm" disabled={busy || !deviceId.trim()} className="w-full">
                <Plus className="h-3.5 w-3.5" />
                Add
              </Button>
            </div>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}
