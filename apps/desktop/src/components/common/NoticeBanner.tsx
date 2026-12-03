import * as React from "react";
import { cn } from "@/lib/utils";

export type NoticeTone = "success" | "error" | "warning" | "info";

const TONE_CLASSES: Record<NoticeTone, string> = {
  success: "border-emerald-500/30 bg-emerald-500/10 text-emerald-300",
  error: "border-destructive/40 bg-destructive/15 text-red-300",
  warning: "border-amber-500/25 bg-amber-500/10 text-amber-200",
  info: "border-primary/30 bg-primary/10 text-foreground",
};

export interface NoticeBannerProps {
  tone: NoticeTone;
  message: string;
  icon?: React.ReactNode;
  onDismiss?: () => void;
  className?: string;
}

export function NoticeBanner({ tone, message, icon, onDismiss, className }: NoticeBannerProps) {
  return (
    <div
      className={cn(
        "flex items-start justify-between gap-2 rounded-md border px-2.5 py-2 text-[11px] leading-snug",
        TONE_CLASSES[tone],
        className,
      )}
    >
      <div className="flex items-start gap-2 min-w-0">
        {icon && <span className="mt-0.5 shrink-0">{icon}</span>}
        <span className="break-words">{message}</span>
      </div>
      {onDismiss && (
        <button
          type="button"
          className="shrink-0 text-[10px] opacity-70 hover:opacity-100 cursor-pointer"
          onClick={onDismiss}
        >
          Dismiss
        </button>
      )}
    </div>
  );
}
