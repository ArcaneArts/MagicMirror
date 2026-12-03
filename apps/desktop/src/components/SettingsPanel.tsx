import { useEffect, useState } from "react";
import { Check, Cloud, ExternalLink, FolderCheck, HardDrive, RefreshCw, Save, Sliders } from "lucide-react";
import { FormField, SectionCard, SettingToggleRow } from "@/components/common";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Separator } from "@/components/ui/separator";
import { formatBytes } from "@/lib/format";
import { runChunkGc } from "@/lib/tauri";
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
  const [gcBusy, setGcBusy] = useState(false);
  const [gcNotice, setGcNotice] = useState<string | null>(null);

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
      <SectionCard
        title="General"
        icon={<Sliders className="h-3.5 w-3.5 text-primary" />}
        actions={
          advertiseUrl ? (
            <span className="font-mono text-[10px] font-normal text-muted-foreground">
              {advertiseUrl}
            </span>
          ) : undefined
        }
        contentClassName="space-y-2.5"
      >
        <SettingToggleRow
          label="Allow LAN connections"
          checked={draft.allowLan}
          onCheckedChange={(checked) => setDraft({ ...draft, allowLan: checked })}
        />
        <SettingToggleRow
          label="Start minimized"
          checked={draft.startMinimizedToTray}
          onCheckedChange={(checked) => setDraft({ ...draft, startMinimizedToTray: checked })}
        />
        <SettingToggleRow
          label="Quiesced Git sync"
          checked={draft.quiescedGitEnabled}
          onCheckedChange={(checked) => setDraft({ ...draft, quiescedGitEnabled: checked })}
        />
        <SettingToggleRow
          label="Encrypt with pinned TLS"
          checked={draft.tlsEnabled}
          onCheckedChange={(checked) => setDraft({ ...draft, tlsEnabled: checked })}
        />

        <div className="grid grid-cols-3 gap-2 pt-1">
          <FormField id="coord-port" label="Port">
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
          </FormField>
          <FormField id="settle-sec" label="Settle (s)">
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
          </FormField>
          <FormField id="bw-limit" label="Limit (KB/s)">
            <Input
              id="bw-limit"
              type="number"
              min={0}
              placeholder="0"
              value={draft.bandwidthLimitKbps}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  bandwidthLimitKbps: Math.max(0, Number(e.target.value) || 0),
                })
              }
            />
          </FormField>
        </div>

        <FormField id="adv-url" label="Advertise URL">
          <Input
            id="adv-url"
            placeholder="Auto"
            value={draft.advertiseUrl}
            onChange={(e) => setDraft({ ...draft, advertiseUrl: e.target.value })}
          />
        </FormField>

        <div className="flex items-center justify-between gap-2 pt-1">
          <span className="text-[11px] text-muted-foreground">
            {gcNotice ?? "Local chunk cache"}
          </span>
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={gcBusy}
            onClick={async () => {
              setGcBusy(true);
              try {
                const r = await runChunkGc();
                setGcNotice(
                  r.removed > 0
                    ? `Freed ${formatBytes(r.bytesReclaimed)} (${r.removed} chunks)`
                    : `Clean (${r.kept} live chunks)`,
                );
              } finally {
                setGcBusy(false);
              }
            }}
          >
            <HardDrive className="h-3 w-3" />
            {gcBusy ? "Cleaning…" : "Clean Cache"}
          </Button>
        </div>
      </SectionCard>

      {extensions?.supported && (
        <SectionCard
          title="Finder Integration"
          icon={<FolderCheck className="h-3.5 w-3.5 text-primary" />}
          actions={
            <>
              <Badge variant={extensions.finderSyncEnabled ? "success" : "warning"}>
                {extensions.finderSyncEnabled && <Check className="h-2.5 w-2.5" />}
                Menu
              </Badge>
              <Badge variant={extensions.fileProviderEnabled ? "success" : "warning"}>
                {extensions.fileProviderEnabled && <Check className="h-2.5 w-2.5" />}
                Cloud
              </Badge>
            </>
          }
          contentClassName="space-y-2"
        >
          {extensions.appPath && (
            <p
              className="truncate font-mono text-[10px] text-muted-foreground"
              title={extensions.appPath}
            >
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
        </SectionCard>
      )}

      <SectionCard
        title="Cloud Storage"
        icon={<Cloud className="h-3.5 w-3.5 text-primary" />}
        contentClassName="space-y-2"
      >
        <div className="grid grid-cols-2 gap-2">
          <FormField id="s3-endpoint" label="S3 Endpoint">
            <Input
              id="s3-endpoint"
              placeholder="https://..."
              value={draft.s3Endpoint}
              onChange={(e) => setDraft({ ...draft, s3Endpoint: e.target.value })}
            />
          </FormField>
          <FormField id="s3-bucket" label="S3 Bucket">
            <Input
              id="s3-bucket"
              value={draft.s3Bucket}
              onChange={(e) => setDraft({ ...draft, s3Bucket: e.target.value })}
            />
          </FormField>
          <FormField id="s3-ak" label="Access Key">
            <Input
              id="s3-ak"
              value={draft.s3AccessKey}
              onChange={(e) => setDraft({ ...draft, s3AccessKey: e.target.value })}
            />
          </FormField>
          <FormField id="s3-sk" label="Secret Key">
            <Input
              id="s3-sk"
              type="password"
              value={draft.s3SecretKey}
              onChange={(e) => setDraft({ ...draft, s3SecretKey: e.target.value })}
            />
          </FormField>
        </div>

        <SettingToggleRow
          label="External S3 offload"
          checked={draft.s3External}
          onCheckedChange={(checked) => setDraft({ ...draft, s3External: checked })}
          className="pt-1"
        />

        <Separator className="my-2" />

        <div className="grid grid-cols-2 gap-2">
          <FormField id="gcs-bucket" label="GCS Bucket">
            <Input
              id="gcs-bucket"
              value={draft.gcsBucket}
              onChange={(e) => setDraft({ ...draft, gcsBucket: e.target.value })}
            />
          </FormField>
          <FormField id="gcs-token" label="GCS Token">
            <Input
              id="gcs-token"
              type="password"
              value={draft.gcsToken}
              onChange={(e) => setDraft({ ...draft, gcsToken: e.target.value })}
            />
          </FormField>
        </div>

        <SettingToggleRow
          label="External GCS offload"
          checked={draft.gcsExternal}
          onCheckedChange={(checked) => setDraft({ ...draft, gcsExternal: checked })}
          className="pt-1"
        />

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
      </SectionCard>
    </form>
  );
}
