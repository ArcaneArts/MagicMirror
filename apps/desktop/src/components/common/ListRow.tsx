import * as React from "react";
import { cn } from "@/lib/utils";

export interface ListRowProps {
  title: React.ReactNode;
  subtitle?: React.ReactNode;
  badges?: React.ReactNode;
  actions?: React.ReactNode;
  monoSubtitle?: boolean;
  className?: string;
}

export function ListRow({
  title,
  subtitle,
  badges,
  actions,
  monoSubtitle = false,
  className,
}: ListRowProps) {
  return (
    <div
      className={cn(
        "flex items-center justify-between gap-2 rounded-md border border-border/60 bg-background/40 px-2.5 py-2",
        className,
      )}
    >
      <div className="min-w-0">
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="truncate text-xs font-medium">{title}</span>
          {badges}
        </div>
        {subtitle && (
          <p
            className={cn(
              "mt-0.5 truncate text-[10px] text-muted-foreground",
              monoSubtitle && "font-mono",
            )}
          >
            {subtitle}
          </p>
        )}
      </div>
      {actions && <div className="flex shrink-0 items-center gap-1">{actions}</div>}
    </div>
  );
}
