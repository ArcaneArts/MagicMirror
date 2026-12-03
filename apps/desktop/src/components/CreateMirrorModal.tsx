import { useEffect, useState } from "react";
import { Link2 } from "lucide-react";
import { FolderPickerInput, FormField, ModalDialog, NoticeBanner } from "@/components/common";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { joinRepository } from "@/lib/tauri";
import type { DesktopState, FolderMode } from "@/lib/types";

interface CreateMirrorModalProps {
  open: boolean;
  initialPath: string;
  initialName: string;
  onClose: () => void;
  onCreated: (state: DesktopState, notice?: string | null) => void;
}

export function CreateMirrorModal({
  open,
  initialPath,
  initialName,
  onClose,
  onCreated,
}: CreateMirrorModalProps) {
  const [name, setName] = useState(initialName);
  const [folderPath, setFolderPath] = useState(initialPath);
  const [inviteKey, setInviteKey] = useState("");
  const [mode, setMode] = useState<FolderMode>("on-demand");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setName(initialName);
      setFolderPath(initialPath);
      setInviteKey("");
      setMode("on-demand");
      setError(null);
    }
  }, [open, initialPath, initialName]);

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!inviteKey.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const res = await joinRepository({
        inviteKey: inviteKey.trim(),
        mode,
        destinationPath: folderPath.trim(),
        customName: name.trim(),
        deviceName: name.trim() || "Mac",
        principal: "owner",
      });
      onCreated(res.state, res.finderNotice);
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <ModalDialog
      open={open}
      title="Create Mirror"
      icon={<Link2 className="h-4 w-4 text-primary" />}
      disableClose={busy}
      onClose={onClose}
    >
      {error && <NoticeBanner tone="error" message={error} className="mb-2.5" />}

      <form onSubmit={handleSubmit} className="space-y-2.5">
        <FormField id="cm-key" label="Key">
          <Input
            id="cm-key"
            autoFocus
            placeholder="mm1:..."
            value={inviteKey}
            onChange={(e) => setInviteKey(e.target.value)}
            className="font-mono"
          />
        </FormField>

        <FormField id="cm-name" label="Name">
          <Input
            id="cm-name"
            placeholder="Folder name"
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
        </FormField>

        <FormField id="cm-path" label="Folder">
          <FolderPickerInput
            id="cm-path"
            value={folderPath}
            onChange={setFolderPath}
            onPickBasename={(base) => {
              if (!name.trim()) setName(base);
            }}
            mono
          />
        </FormField>

        <FormField id="cm-mode" label="Mode">
          <Select
            id="cm-mode"
            value={mode}
            onChange={(e) => {
              const val = e.target.value;
              if (val === "on-demand" || val === "full-sync") setMode(val);
            }}
          >
            <option value="on-demand">On-Demand (Cloud Placeholders)</option>
            <option value="full-sync">Full Sync</option>
          </Select>
        </FormField>

        <div className="flex justify-end gap-2 pt-2">
          <Button type="button" variant="ghost" onClick={onClose} disabled={busy}>
            Cancel
          </Button>
          <Button type="submit" disabled={busy || !inviteKey.trim()}>
            {busy ? "Connecting…" : "Save"}
          </Button>
        </div>
      </form>
    </ModalDialog>
  );
}
