import { AlertTriangle, Check, ExternalLink, RefreshCw, Wand2 } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import type { ExtensionHealth } from "@/lib/types";

interface ExtensionSetupBannerProps {
  health: ExtensionHealth | null;
  busy: boolean;
  onEnable: () => Promise<void>;
  onOpenSettings: () => Promise<void>;
  onRecheck: () => Promise<void>;
}

export function ExtensionSetupBanner({
  health,
  busy,
  onEnable,
  onOpenSettings,
  onRecheck,
}: ExtensionSetupBannerProps) {
  if (!health || !health.supported) {
    return null;
  }

  const allReady =
    health.appInstalled && health.finderSyncEnabled && health.fileProviderEnabled;
  if (allReady) {
    return null;
  }

  const guidance = !health.appInstalled
    ? "Install Magic Mirror.app in Applications to enable Finder actions."
    : "Turn on Magic Mirror in System Settings → Login Items & Extensions.";

  return (
    <div className="mb-3 rounded-lg border border-amber-500/30 bg-amber-500/10 p-2.5 text-xs">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-medium text-amber-200">
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-400" />
          <span>Finder Integration</span>
        </div>
        <div className="flex items-center gap-1">
          <Badge variant={health.finderSyncEnabled ? "success" : "warning"}>
            {health.finderSyncEnabled && <Check className="h-2.5 w-2.5" />}
            Finder Menu
          </Badge>
          <Badge variant={health.fileProviderEnabled ? "success" : "warning"}>
            {health.fileProviderEnabled && <Check className="h-2.5 w-2.5" />}
            Cloud Files
          </Badge>
        </div>
      </div>

      <p className="mt-1.5 text-[11px] text-amber-100/80">{guidance}</p>

      <div className="mt-2 flex items-center gap-1.5">
        <Button
          type="button"
          size="sm"
          variant="default"
          disabled={busy}
          onClick={() => void onEnable()}
        >
          <Wand2 className="h-3 w-3" />
          {busy ? "Setting up…" : "Enable"}
        </Button>
        {health.appInstalled && (
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={busy}
            onClick={() => void onOpenSettings()}
          >
            <ExternalLink className="h-3 w-3" />
            System Settings
          </Button>
        )}
        <Button
          type="button"
          size="icon"
          variant="ghost"
          disabled={busy}
          onClick={() => void onRecheck()}
          title="Recheck"
          className="ml-auto h-7 w-7"
        >
          <RefreshCw className={`h-3 w-3 ${busy ? "animate-spin" : ""}`} />
        </Button>
      </div>
    </div>
  );
}
