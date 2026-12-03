import { useEffect, useState } from "react";
import { RefreshCw, Save, Sliders, Cloud } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import type { AppSettings } from "@/lib/types";

interface SettingsPanelProps {
  settings: AppSettings;
  advertiseUrl: string;
  onSave: (settings: AppSettings) => Promise<void>;
}

export function SettingsPanel({ settings, advertiseUrl, onSave }: SettingsPanelProps) {
  const [draft, setDraft] = useState<AppSettings>(settings);
  const [saving, setSaving] = useState(false);
  const [savedNotice, setSavedNotice] = useState<string | null>(null);

  useEffect(() => {
    setDraft(settings);
  }, [settings]);

  async function handleSave(e: React.FormEvent) {
    e.preventDefault();
    setSaving(true);
    setSavedNotice(null);
    try {
      await onSave({
        ...draft,
        quietSettleSeconds: Math.max(1, draft.quietSettleSeconds),
        defaultMinCopies: Math.max(1, draft.defaultMinCopies),
        coordinatorPort: draft.coordinatorPort || 8100,
      });
      setSavedNotice("Settings saved and embedded workers reconciled.");
    } finally {
      setSaving(false);
    }
  }

  return (
    <form onSubmit={handleSave} className="space-y-3">
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <Sliders className="h-3.5 w-3.5 text-primary" />
            Embedded Coordinator &amp; LAN Sharing
          </CardTitle>
          <CardDescription>
            Active invite address: <span className="font-mono">{advertiseUrl || "—"}</span>
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2.5">
          <div className="flex items-center justify-between">
            <div>
              <Label>Run embedded Rust coordinator</Label>
              <p className="text-[10px] text-muted-foreground">
                Hosts SQLite multi-repo state locally with zero PostgreSQL setup.
              </p>
            </div>
            <Switch
              checked={draft.embeddedCoordinatorEnabled}
              onCheckedChange={(checked) =>
                setDraft({ ...draft, embeddedCoordinatorEnabled: checked })
              }
            />
          </div>

          <div className="flex items-center justify-between">
            <div>
              <Label>Allow LAN / VPN peer connections</Label>
              <p className="text-[10px] text-muted-foreground">
                Binds on 0.0.0.0 so other computers on your LAN/Tailscale can join.
              </p>
            </div>
            <Switch
              checked={draft.allowLan}
              onCheckedChange={(checked) => setDraft({ ...draft, allowLan: checked })}
            />
          </div>

          <div className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="coord-port">Coordinator Port</Label>
              <Input
                id="coord-port"
                type="number"
                min={1024}
                max={65535}
                value={draft.coordinatorPort}
                onChange={(e) =>
                  setDraft({ ...draft, coordinatorPort: Number(e.target.value) || 8100 })
                }
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="settle-sec">Quiet Settle Delay (s)</Label>
              <Input
                id="settle-sec"
                type="number"
                min={1}
                max={60}
                value={draft.quietSettleSeconds}
                onChange={(e) =>
                  setDraft({
                    ...draft,
                    quietSettleSeconds: Math.max(1, Number(e.target.value) || 2),
                  })
                }
              />
            </div>
          </div>

          <div className="space-y-1">
            <Label htmlFor="adv-url">Override Advertise URL (optional)</Label>
            <Input
              id="adv-url"
              placeholder="Auto-detected LAN IP (or https://sync.example.com)"
              value={draft.advertiseUrl}
              onChange={(e) => setDraft({ ...draft, advertiseUrl: e.target.value })}
            />
          </div>

          <Separator className="my-2" />

          <div className="space-y-2.5">
            <div className="flex items-center justify-between">
              <div>
                <Label>Start minimized in system tray</Label>
                <p className="text-[10px] text-muted-foreground">
                  Closing this window hides it back to the menu bar icon.
                </p>
              </div>
              <Switch
                checked={draft.startMinimizedToTray}
                onCheckedChange={(checked) => setDraft({ ...draft, startMinimizedToTray: checked })}
              />
            </div>
            <div className="flex items-center justify-between">
              <div>
                <Label>Quiesced Git mode</Label>
                <p className="text-[10px] text-muted-foreground">
                  Allow syncing standalone repositories when no Git locks are active.
                </p>
              </div>
              <Switch
                checked={draft.quiescedGitEnabled}
                onCheckedChange={(checked) => setDraft({ ...draft, quiescedGitEnabled: checked })}
              />
            </div>
          </div>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <Cloud className="h-3.5 w-3.5 text-primary" />
            Optional Cloud Offload Backends (S3 / MinIO &amp; GCS)
          </CardTitle>
          <CardDescription>
            Peer-to-peer offload works without cloud. Configure S3 or Google Cloud Storage for
            always-on cloud redundancy.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2">
          <div className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="s3-endpoint">S3 / MinIO Endpoint</Label>
              <Input
                id="s3-endpoint"
                placeholder="https://s3.us-east-1.amazonaws.com"
                value={draft.s3Endpoint}
                onChange={(e) => setDraft({ ...draft, s3Endpoint: e.target.value })}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="s3-bucket">S3 Bucket (Object Lock)</Label>
              <Input
                id="s3-bucket"
                placeholder="magic-mirror-prod"
                value={draft.s3Bucket}
                onChange={(e) => setDraft({ ...draft, s3Bucket: e.target.value })}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="s3-ak">S3 Access Key</Label>
              <Input
                id="s3-ak"
                value={draft.s3AccessKey}
                onChange={(e) => setDraft({ ...draft, s3AccessKey: e.target.value })}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="s3-sk">S3 Secret Key</Label>
              <Input
                id="s3-sk"
                type="password"
                value={draft.s3SecretKey}
                onChange={(e) => setDraft({ ...draft, s3SecretKey: e.target.value })}
              />
            </div>
          </div>
          <div className="flex items-center justify-between pt-1">
            <Label>Count S3 endpoint as external failure domain (HTTPS only)</Label>
            <Switch
              checked={draft.s3External}
              onCheckedChange={(checked) => setDraft({ ...draft, s3External: checked })}
            />
          </div>

          <Separator className="my-2" />

          <div className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="gcs-bucket">GCS Bucket</Label>
              <Input
                id="gcs-bucket"
                placeholder="my-mirror-gcs-bucket"
                value={draft.gcsBucket}
                onChange={(e) => setDraft({ ...draft, gcsBucket: e.target.value })}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="gcs-token">GCS OAuth Bearer Token</Label>
              <Input
                id="gcs-token"
                type="password"
                value={draft.gcsToken}
                onChange={(e) => setDraft({ ...draft, gcsToken: e.target.value })}
              />
            </div>
          </div>
          <div className="flex items-center justify-between pt-1">
            <Label>Count GCS bucket as external failure domain</Label>
            <Switch
              checked={draft.gcsExternal}
              onCheckedChange={(checked) => setDraft({ ...draft, gcsExternal: checked })}
            />
          </div>

          <div className="pt-2">
            <Button type="submit" size="sm" disabled={saving} className="w-full">
              {saving ? <RefreshCw className="h-3.5 w-3.5 animate-spin" /> : <Save className="h-3.5 w-3.5" />}
              {saving ? "Saving…" : "Save Settings & Reconcile Workers"}
            </Button>
            {savedNotice && (
              <p className="mt-1.5 text-center text-[11px] text-emerald-400">{savedNotice}</p>
            )}
          </div>
        </CardContent>
      </Card>
    </form>
  );
}
