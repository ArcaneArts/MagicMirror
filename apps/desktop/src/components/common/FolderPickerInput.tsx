import { FolderOpen } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { pathBasename } from "@/lib/format";
import { pickFolder } from "@/lib/tauri";

export interface FolderPickerInputProps {
  id?: string;
  value: string;
  onChange: (value: string) => void;
  onPickBasename?: (basename: string) => void;
  placeholder?: string;
  mono?: boolean;
}

export function FolderPickerInput({
  id,
  value,
  onChange,
  onPickBasename,
  placeholder,
  mono = false,
}: FolderPickerInputProps) {
  async function handlePick() {
    const chosen = await pickFolder();
    if (!chosen) return;
    onChange(chosen);
    if (onPickBasename) {
      const base = pathBasename(chosen);
      if (base) onPickBasename(base);
    }
  }

  return (
    <div className="flex gap-1.5">
      <Input
        id={id}
        placeholder={placeholder}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className={mono ? "font-mono" : undefined}
      />
      <Button type="button" variant="outline" onClick={() => void handlePick()} title="Browse">
        <FolderOpen className="h-3.5 w-3.5" />
      </Button>
    </div>
  );
}
