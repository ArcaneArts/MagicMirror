import * as React from "react";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { cn } from "@/lib/utils";

export interface SectionCardProps {
  title: string;
  icon?: React.ReactNode;
  actions?: React.ReactNode;
  children?: React.ReactNode;
  className?: string;
  contentClassName?: string;
}

export function SectionCard({
  title,
  icon,
  actions,
  children,
  className,
  contentClassName,
}: SectionCardProps) {
  return (
    <Card className={className}>
      <CardHeader>
        <div className="flex items-center justify-between gap-2">
          <CardTitle className="flex items-center gap-1.5">
            {icon}
            <span>{title}</span>
          </CardTitle>
          {actions && <div className="flex items-center gap-1.5">{actions}</div>}
        </div>
      </CardHeader>
      {children !== undefined && children !== null && (
        <CardContent className={cn(contentClassName)}>{children}</CardContent>
      )}
    </Card>
  );
}
