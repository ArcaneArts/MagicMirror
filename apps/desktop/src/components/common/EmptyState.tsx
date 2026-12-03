import * as React from "react";
import { cn } from "@/lib/utils";

export interface EmptyStateProps {
  message: string;
  icon?: React.ReactNode;
  centered?: boolean;
  className?: string;
}

export function EmptyState({ message, icon, centered = false, className }: EmptyStateProps) {
  return (
    <div
      className={cn(
        "flex items-center gap-1.5 text-[11px] text-muted-foreground",
        centered && "justify-center py-2 text-xs",
        className,
      )}
    >
      {icon}
      <span>{message}</span>
    </div>
  );
}
