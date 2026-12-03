import { useEffect, useState } from "react";
import { Check, Cloud, ExternalLink, FolderCheck, RefreshCw, Save, Sliders } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import type { AppSettings, ExtensionHealth } from "@/lib/types";

interface SettingsPanelProps {
  settings: AppSettings;
  advertiseUrl: string;
  extensions: ExtensionHealth | null;
  extensionBusy: boolean;
  onSave: (settings: AppSettings) => Promise<void>;
  onSetupExtensions: () => Promise<void>;
  onOpenExtensionSettings: () => Promise<void>;
}

export function SettingsPanel({
  settings,
  advertiseUrl,
  extensions,
  extensionBusy,
  onSave,
  onSetupExtensions,
  onOpenExtensionSettings,
}: SettingsPanelProps) {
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
      setSavedNotice("Saved.");
    } finally {
      setSaving(false);
    }
  }

  return (
    <form onSubmit={handleSave} className="space-y-3">
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center justify-between">
            <span className="flex items-center gap-1.5">
              <Sliders className="h-3.5 w-3.5 text-primary" />
              General
            </span>
            <span className="font-mono text-[10px] font-normal text-muted-foreground">
              {advertiseUrl || ""}
            </span>
          </CardTitle>
        </CardHeader>
        <CardContent className="space-y-2.5">
          <div className="flex items-center justify-between">
            <Label>Allow LAN connections</Label>
            <Switch
              checked={draft.allowLan}
              onCheckedChange={(checked) => setDraft({ ...draft, allowLan: checked })}
            />
          </div>

          <div className="flex items-center justify-between">
            <Label>Start minimized</Label>
            <Switch
              checked={draft.startMinimizedToTray}
              onCheckedChange={(checked) => setDraft({ ...draft, startMinimizedToTray: checked })}
            />
          </div>

          <div className="flex items-center justify-between">
            <Label>Quiesced Git sync</Label>
            <Switch
              checked={draft.quiescedGitEnabled}
              onCheckedChange={(checked) => setDraft({ ...draft, quiescedGitEnabled: checked })}
            />
          </div>

          <div className="grid grid-cols-2 gap-2 pt-1">
            <div className="space-y-1">
              <Label htmlFor="coord-port">Port</Label>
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
              <Label htmlFor="settle-sec">Settle delay (s)</Label>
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
            <Label htmlFor="adv-url">Advertise URL</Label>
            <Input
              id="adv-url"
              placeholder="Auto"
              value={draft.advertiseUrl}
              onChange={(e) => setDraft({ ...draft, advertiseUrl: e.target.value })}
            />
          </div>
        </CardContent>
      </Card>

      {extensions?.supported && (
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center justify-between">
              <span className="flex items-center gap-1.5">
                <FolderCheck className="h-3.5 w-3.5 text-primary" />
                Finder Integration
              </span>
              <div className="flex items-center gap-1">
                <Badge variant={extensions.finderSyncEnabled ? "success" : "warning"}>
                  {extensions.finderSyncEnabled && <Check className="h-2.5 w-2.5" />}
                  Menu
                </Badge>
                <Badge variant={extensions.fileProviderEnabled ? "success" : "warning"}>
                  {extensions.fileProviderEnabled && <Check className="h-2.5 w-2.5" />}
                  Cloud
                </Badge>
              </div>
            </CardTitle>
          </CardHeader>
          <CardContent className="space-y-2">
            {extensions.appPath && (
              <p className="truncate font-mono text-[10px] text-muted-foreground" title={extensions.appPath}>
                {extensions.appPath}
              </p>
            )}
            <div className="flex items-center gap-1.5">
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={extensionBusy}
                onClick={() => void onSetupExtensions()}
                className="flex-1"
              >
                <RefreshCw className={`h-3 w-3 ${extensionBusy ? "animate-spin" : ""}`} />
                Re-register
              </Button>
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={extensionBusy}
                onClick={() => void onOpenExtensionSettings()}
                className="flex-1"
              >
                <ExternalLink className="h-3 w-3" />
                System Settings
              </Button>
            </div>
          </CardContent>
        </Card>
      )}

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-1.5">
            <Cloud className="h-3.5 w-3.5 text-primary" />
            Cloud Storage
          </CardTitle>
        </CardHeader>
        <CardContent className="space-y-2">
          <div className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="s3-endpoint">S3 Endpoint</Label>
              <Input
                id="s3-endpoint"
                placeholder="https://..."
                value={draft.s3Endpoint}
                onChange={(e) => setDraft({ ...draft, s3Endpoint: e.target.value })}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="s3-bucket">S3 Bucket</Label>
              <Input
                id="s3-bucket"
                value={draft.s3Bucket}
                onChange={(e) => setDraft({ ...draft, s3Bucket: e.target.value })}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="s3-ak">Access Key</Label>
              <Input
                id="s3-ak"
                value={draft.s3AccessKey}
                onChange={(e) => setDraft({ ...draft, s3AccessKey: e.target.value })}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="s3-sk">Secret Key</Label>
              <Input
                id="s3-sk"
                type="password"
                value={draft.s3SecretKey}
                onChange={(e) => setDraft({ ...draft, s3SecretKey: e.target.value })}
              />
            </div>
          </div>
          <div className="flex items-center justify-between pt-1">
            <Label>External S3 offload</Label>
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
                value={draft.gcsBucket}
                onChange={(e) => setDraft({ ...draft, gcsBucket: e.target.value })}
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="gcs-token">GCS Token</Label>
              <Input
                id="gcs-token"
                type="password"
                value={draft.gcsToken}
                onChange={(e) => setDraft({ ...draft, gcsToken: e.target.value })}
              />
            </div>
          </div>
          <div className="flex items-center justify-between pt-1">
            <Label>External GCS offload</Label>
            <Switch
              checked={draft.gcsExternal}
              onCheckedChange={(checked) => setDraft({ ...draft, gcsExternal: checked })}
            />
          </div>

          <div className="pt-2">
            <Button type="submit" size="sm" disabled={saving} className="w-full">
              {saving ? (
                <RefreshCw className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Save className="h-3.5 w-3.5" />
              )}
              {saving ? "Saving…" : "Save"}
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
