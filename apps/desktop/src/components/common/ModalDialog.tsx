import * as React from "react";
import { useEffect } from "react";
import { X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

export interface ModalDialogProps {
  open: boolean;
  title: string;
  icon?: React.ReactNode;
  subtitle?: string;
  titleClassName?: string;
  disableClose?: boolean;
  onClose: () => void;
  footer?: React.ReactNode;
  children: React.ReactNode;
}

export function ModalDialog({
  open,
  title,
  icon,
  subtitle,
  titleClassName,
  disableClose = false,
  onClose,
  footer,
  children,
}: ModalDialogProps) {
  useEffect(() => {
    if (!open || disableClose) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, disableClose, onClose]);

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
      role="dialog"
      aria-modal="true"
    >
      <div className="w-full max-w-sm rounded-lg border bg-card p-4 shadow-xl">
        <div className="mb-2.5 flex items-center justify-between gap-2">
          <h2 className={cn("flex items-center gap-1.5 text-sm font-semibold", titleClassName)}>
            {icon}
            <span className="truncate">{title}</span>
          </h2>
          <Button
            type="button"
            size="icon"
            variant="ghost"
            onClick={onClose}
            disabled={disableClose}
            aria-label="Close"
          >
            <X className="h-3.5 w-3.5" />
          </Button>
        </div>

        {subtitle && (
          <p className="mb-3 truncate font-mono text-[11px] text-muted-foreground" title={subtitle}>
            {subtitle}
          </p>
        )}

        <div>{children}</div>

        {footer && <div className="mt-3 flex justify-end gap-2">{footer}</div>}
      </div>
    </div>
  );
}
