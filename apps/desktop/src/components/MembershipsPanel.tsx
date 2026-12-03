import { useState } from "react";
import { Plus, Shield, Trash2, UserCheck, UserX } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { MemberRole, Membership } from "@/lib/types";

interface MembershipsPanelProps {
  memberships: Membership[];
  onUpsert: (member: Membership) => Promise<void>;
  onRemove: (id: string) => Promise<void>;
}

export function MembershipsPanel({ memberships, onUpsert, onRemove }: MembershipsPanelProps) {
  const [deviceId, setDeviceId] = useState("");
  const [principal, setPrincipal] = useState("cyberpwn");
  const [deviceName, setDeviceName] = useState("");
  const [role, setRole] = useState<MemberRole>("write");
  const [peerUrl, setPeerUrl] = useState("http://127.0.0.1:8103");
  const [busy, setBusy] = useState(false);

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
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-3">
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <Shield className="h-3.5 w-3.5 text-primary" />
            Enrolled Devices &amp; Principals
          </CardTitle>
          <CardDescription>
            Each person maps to distinct device identities with scoped read, write, or admin grants.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2">
          {memberships.length === 0 ? (
            <p className="text-[11px] text-muted-foreground">No devices registered yet.</p>
          ) : (
            memberships.map((member) => (
              <div
                key={member.id}
                className="flex items-center justify-between gap-2 rounded-md border bg-background/40 p-2.5"
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5">
                    <span className="truncate text-xs font-medium">{member.deviceName}</span>
                    <Badge variant="outline" className="font-mono">
                      {member.id}
                    </Badge>
                    <Badge
                      variant={
                        member.status === "active"
                          ? "success"
                          : member.status === "revoked"
                            ? "destructive"
                            : "secondary"
                      }
                    >
                      {member.status}
                    </Badge>
                  </div>
                  <p className="mt-0.5 truncate text-[10px] text-muted-foreground">
                    {member.principal} · role: {member.role}
                    {member.peerUrl ? ` · ${member.peerUrl}` : " · read-only client"}
                  </p>
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() =>
                      onUpsert({
                        ...member,
                        status: member.status === "revoked" ? "active" : "revoked",
                      })
                    }
                    title={member.status === "revoked" ? "Restore device" : "Revoke device"}
                  >
                    {member.status === "revoked" ? (
                      <UserCheck className="h-3 w-3" />
                    ) : (
                      <UserX className="h-3 w-3" />
                    )}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => onRemove(member.id)}
                    title="Remove membership"
                  >
                    <Trash2 className="h-3 w-3 text-muted-foreground hover:text-destructive" />
                  </Button>
                </div>
              </div>
            ))
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>Enroll Device Membership</CardTitle>
          <CardDescription>Add a device identity to this Magic Mirror surface.</CardDescription>
        </CardHeader>
        <CardContent>
          <form onSubmit={handleAdd} className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="member-id">Device ID</Label>
              <Input
                id="member-id"
                placeholder="studio-mac"
                value={deviceId}
                onChange={(e) => setDeviceId(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="member-principal">Principal</Label>
              <Input
                id="member-principal"
                placeholder="cyberpwn"
                value={principal}
                onChange={(e) => setPrincipal(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="member-name">Display Name</Label>
              <Input
                id="member-name"
                placeholder="Mac Studio"
                value={deviceName}
                onChange={(e) => setDeviceName(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="member-role">Permission</Label>
              <select
                id="member-role"
                value={role}
                onChange={(e) => setRole(e.target.value as MemberRole)}
                className="flex h-8 w-full rounded-md border border-input bg-background/60 px-2 text-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              >
                <option value="read">Read (Browse / On-Demand)</option>
                <option value="write">Write (Peer Sync)</option>
                <option value="admin">Admin (Collection Operator)</option>
              </select>
            </div>
            {role !== "read" && (
              <div className="col-span-2 space-y-1">
                <Label htmlFor="member-peer">Peer Endpoint</Label>
                <Input
                  id="member-peer"
                  placeholder="http://127.0.0.1:8103"
                  value={peerUrl}
                  onChange={(e) => setPeerUrl(e.target.value)}
                />
              </div>
            )}
            <div className="col-span-2 pt-1">
              <Button type="submit" size="sm" disabled={busy || !deviceId.trim()} className="w-full">
                <Plus className="h-3.5 w-3.5" />
                Add Membership
              </Button>
            </div>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}
