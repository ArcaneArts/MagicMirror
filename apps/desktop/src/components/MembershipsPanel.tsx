import { useCallback, useEffect, useState } from "react";
import { Plus, RefreshCw, Shield, Trash2, UserCheck, UserX } from "lucide-react";
import { EmptyState, FormField, ListRow, SectionCard } from "@/components/common";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { sanitizeDeviceId } from "@/lib/format";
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
    const id = sanitizeDeviceId(deviceId);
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
      <SectionCard
        title="Devices"
        icon={<Shield className="h-3.5 w-3.5 text-primary" />}
        actions={
          <>
            <Select
              compact
              value={selectedRepo}
              onChange={(e) => setSelectedRepo(e.target.value)}
              className="w-auto"
            >
              <option value="default">default</option>
              {localRepos.map((g) => (
                <option key={g.id} value={g.repoId}>
                  {g.name}
                </option>
              ))}
            </Select>
            <Button size="icon" variant="ghost" onClick={() => void refreshLive()} title="Refresh">
              <RefreshCw className={`h-3.5 w-3.5 ${loadingLive ? "animate-spin" : ""}`} />
            </Button>
          </>
        }
        contentClassName="space-y-2"
      >
        {liveMembers.length === 0 ? (
          <EmptyState message="No devices enrolled." />
        ) : (
          liveMembers.map((m) => (
            <ListRow
              key={m.id}
              title={m.deviceName || m.id}
              badges={
                <Badge variant={m.revoked ? "destructive" : "success"}>
                  {m.revoked ? "revoked" : m.role}
                </Badge>
              }
              subtitle={`${m.principal || "member"}${m.peer ? ` · ${m.peer}` : ""}`}
              actions={
                <Button
                  size="sm"
                  variant="outline"
                  onClick={async () => {
                    await updateLiveMember(selectedRepo, m.id, undefined, !m.revoked);
                    await refreshLive();
                  }}
                  title={m.revoked ? "Restore access" : "Revoke access"}
                >
                  {m.revoked ? <UserCheck className="h-3 w-3" /> : <UserX className="h-3 w-3" />}
                </Button>
              }
            />
          ))
        )}
      </SectionCard>

      <SectionCard title="Add Device" contentClassName="space-y-2">
        {memberships.map((member) => (
          <ListRow
            key={member.id}
            title={member.deviceName}
            badges={<Badge variant="secondary">{member.role}</Badge>}
            subtitle={member.principal}
            actions={
              <Button size="sm" variant="ghost" onClick={() => void onRemove(member.id)}>
                <Trash2 className="h-3 w-3 text-muted-foreground hover:text-destructive" />
              </Button>
            }
          />
        ))}

        <form onSubmit={handleAdd} className="grid grid-cols-2 gap-2 pt-1">
          <FormField id="member-id" label="ID">
            <Input
              id="member-id"
              placeholder="studio-mac"
              value={deviceId}
              onChange={(e) => setDeviceId(e.target.value)}
            />
          </FormField>

          <FormField id="member-principal" label="User">
            <Input
              id="member-principal"
              value={principal}
              onChange={(e) => setPrincipal(e.target.value)}
            />
          </FormField>

          <FormField id="member-name" label="Name">
            <Input
              id="member-name"
              placeholder="Mac Studio"
              value={deviceName}
              onChange={(e) => setDeviceName(e.target.value)}
            />
          </FormField>

          <FormField id="member-role" label="Role">
            <Select
              id="member-role"
              value={role}
              onChange={(e) => {
                const val = e.target.value;
                if (val === "read" || val === "write" || val === "admin") setRole(val);
              }}
            >
              <option value="read">Read</option>
              <option value="write">Write</option>
              <option value="admin">Admin</option>
            </Select>
          </FormField>

          <div className="col-span-2 pt-1">
            <Button type="submit" size="sm" disabled={busy || !deviceId.trim()} className="w-full">
              <Plus className="h-3.5 w-3.5" />
              Add
            </Button>
          </div>
        </form>
      </SectionCard>
    </div>
  );
}
