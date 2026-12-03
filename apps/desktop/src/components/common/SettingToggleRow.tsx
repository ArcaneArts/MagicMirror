import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { cn } from "@/lib/utils";

export interface SettingToggleRowProps {
  label: string;
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  className?: string;
}

export function SettingToggleRow({
  label,
  checked,
  onCheckedChange,
  className,
}: SettingToggleRowProps) {
  return (
    <div className={cn("flex items-center justify-between gap-2", className)}>
      <Label>{label}</Label>
      <Switch checked={checked} onCheckedChange={onCheckedChange} />
    </div>
  );
}
