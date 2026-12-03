import * as React from "react";
import { Card, CardContent } from "@/components/ui/card";

export interface StatTileProps {
  label: string;
  value: React.ReactNode;
  icon: React.ReactNode;
}

export function StatTile({ label, value, icon }: StatTileProps) {
  return (
    <Card>
      <CardContent className="p-3">
        <div className="flex items-center justify-between text-muted-foreground">
          <span className="text-[11px]">{label}</span>
          {icon}
        </div>
        <div className="mt-1 text-lg font-semibold tabular-nums">{value}</div>
      </CardContent>
    </Card>
  );
}
