import { useEffect, useState } from "react";
import { Save, Sliders } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import type { AppSettings } from "@/lib/types";

interface SettingsPanelProps {
  settings: AppSettings;
  onSave: (settings: AppSettings) => Promise<void>;
}

export function SettingsPanel({ settings, onSave }: SettingsPanelProps) {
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
      });
      setSavedNotice("Settings saved and coordinator refreshed.");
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
            Coordinator &amp; Worker Connection
          </CardTitle>
          <CardDescription>
            Connect to a running Rust Magic Mirror coordinator for live status and protection
            telemetry.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2.5">
          <div className="space-y-1">
            <Label htmlFor="coord-url">Coordinator URL (loopback)</Label>
            <Input
              id="coord-url"
              value={draft.coordinatorUrl}
              onChange={(e) => setDraft({ ...draft, coordinatorUrl: e.target.value })}
              placeholder="http://127.0.0.1:8100"
            />
          </div>
          <div className="space-y-1">
            <Label htmlFor="coord-token">Device Secret Token (32+ chars)</Label>
            <Input
              id="coord-token"
              type="password"
              value={draft.deviceToken}
              onChange={(e) => setDraft({ ...draft, deviceToken: e.target.value })}
              placeholder="Optional read-only or peer device token"
            />
          </div>
          <div className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="settle-sec">Quiet Settle Delay (s)</Label>
              <Input
                id="settle-sec"
                type="number"
                min={1}
                max={60}
                value={draft.quietSettleSeconds}
                onChange={(e) =>
                  setDraft({ ...draft, quietSettleSeconds: Math.max(1, Number(e.target.value) || 2) })
                }
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="min-copies">Default Offload Floor</Label>
              <Input
                id="min-copies"
                type="number"
                min={1}
                max={5}
                value={draft.defaultMinCopies}
                onChange={(e) =>
                  setDraft({ ...draft, defaultMinCopies: Math.max(1, Number(e.target.value) || 1) })
                }
              />
            </div>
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
                <Label>Launch at login</Label>
                <p className="text-[10px] text-muted-foreground">
                  Keep the managed tray helper ready after sign-in.
                </p>
              </div>
              <Switch
                checked={draft.launchAtLogin}
                onCheckedChange={(checked) => setDraft({ ...draft, launchAtLogin: checked })}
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

          <div className="pt-2">
            <Button type="submit" size="sm" disabled={saving} className="w-full">
              <Save className="h-3.5 w-3.5" />
              {saving ? "Saving…" : "Save Settings & Refresh"}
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
