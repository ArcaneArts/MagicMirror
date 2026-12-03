import * as React from "react";
import { useState } from "react";
import { Check, Copy } from "lucide-react";
import { Button, type ButtonProps } from "@/components/ui/button";

export interface CopyActionButtonProps extends Omit<ButtonProps, "onClick"> {
  label: string;
  icon?: React.ReactNode;
  onCopy: () => Promise<void>;
}

export function CopyActionButton({
  label,
  icon,
  onCopy,
  size = "sm",
  variant = "outline",
  ...props
}: CopyActionButtonProps) {
  const [copied, setCopied] = useState(false);

  async function handleClick() {
    await onCopy();
    setCopied(true);
    window.setTimeout(() => setCopied(false), 2000);
  }

  return (
    <Button
      type="button"
      size={size}
      variant={variant}
      onClick={() => void handleClick()}
      {...props}
    >
      {copied ? (
        <Check className="h-3 w-3 text-emerald-400" />
      ) : (
        icon ?? <Copy className="h-3 w-3" />
      )}
      {label}
    </Button>
  );
}
