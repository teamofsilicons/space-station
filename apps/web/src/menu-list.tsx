"use client";
// The open menu: Silicon UI's dropdown, hung from an invisible point instead of a button.
import { Fragment, useRef } from "react";
import { DropdownMenuContent, DropdownMenuItem, DropdownMenuRoot, DropdownMenuSeparator, DropdownMenuTrigger } from "@teamofsilicons/silicon-ui/dropdown-menu";
import type { OpenMenu } from "./menu";
import { Icon } from "./icons";

export function MenuList(p: { menu: OpenMenu | undefined; close: () => void }) {
  // A closing menu keeps its items while it fades out.
  const last = useRef(p.menu);
  if (p.menu) last.current = p.menu;
  const m = last.current;
  if (!m) return null;
  return (
    <DropdownMenuRoot key={m.n} open={!!p.menu} onOpenChange={(open) => !open && p.close()} modal={false}>
      <DropdownMenuTrigger asChild>
        <span className="menu-point" style={{ left: m.at.x, top: m.at.y }} aria-hidden="true" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" onCloseAutoFocus={(e) => e.preventDefault()}>
        {m.items.map((item, i) => (
          <Fragment key={i}>
            {item === "-" ? (
              <DropdownMenuSeparator />
            ) : (
              <DropdownMenuItem icon={<Icon name={item.icon || "blank"} />} shortcut={item.keys} destructive={item.danger} disabled={item.disabled} onSelect={item.run}>
                {item.label}
              </DropdownMenuItem>
            )}
          </Fragment>
        ))}
      </DropdownMenuContent>
    </DropdownMenuRoot>
  );
}
