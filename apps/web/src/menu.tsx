"use client";
// Menus: one at a time, anywhere, at the pointer or under what was clicked. The list itself is Silicon
// UI's dropdown (menu-list.tsx), fetched with the first menu.
import { useEffect, type MouseEvent as ReactMouseEvent } from "react";
import { store, useStore } from "./store";
import { later } from "./ui";

export type MenuItem = { label: string; icon?: string; keys?: string; run: () => void; danger?: boolean; disabled?: boolean } | "-";
export type OpenMenu = { at: { x: number; y: number }; items: MenuItem[]; n: number };
const menu = store<OpenMenu | undefined>(undefined);
let opened = 0;
export const closeMenu = () => menu.set(undefined);

/** Opens a menu at the pointer for a right click, else under the element that was clicked. */
export function openMenu(e: ReactMouseEvent | MouseEvent, items: MenuItem[], anchor = e.currentTarget as HTMLElement) {
  e.preventDefault();
  e.stopPropagation();
  const r = e.type === "contextmenu" ? undefined : anchor.getBoundingClientRect();
  menu.set({ at: r ? { x: r.left, y: r.bottom } : { x: e.clientX, y: e.clientY }, items, n: ++opened });
}

export const MenuList = later(() => import("./menu-list").then((m) => m.MenuList));
let used = false;
export function MenuHost() {
  const m = useStore(menu);
  // A click into an iframe (a live window) reaches no listener here; the window's blur does.
  useEffect(() => (addEventListener("blur", closeMenu), () => removeEventListener("blur", closeMenu)), []);
  used ||= !!m;
  return used ? <MenuList menu={m} close={closeMenu} /> : null;
}
