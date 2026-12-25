"use client";
// Notifications meant for whoever is signed in, as toasts, whatever page is open. What fired while no
// station was open is on the Notifications page.
import { wsUrl } from "../lib/api";
import { say } from "./toasts";

const LASTED = 30_000;

/** Listens until the returned function is called; `show` opens the Notifications page. */
export function listen(show: () => void) {
  let socket: WebSocket, timer: ReturnType<typeof setTimeout>;
  let wait = 1000,
    over = false;
  const connect = () => {
    const since = Date.now();
    socket = new WebSocket(wsUrl());
    socket.onmessage = (e) => {
      const m = JSON.parse(e.data);
      if (m.type === "notification") say({ key: m.event_id, title: m.name, text: m.text, tone: "note", action: { label: "Open", run: show } });
    };
    socket.onclose = (e) => {
      // 4xxx: this session is refused, and asking again would not change that.
      if (over || e.code >= 4000) return;
      wait = Date.now() - since > LASTED ? 1000 : Math.min(wait * 2, 60_000);
      timer = setTimeout(connect, wait * (0.5 + Math.random() / 2));
    };
  };
  connect();
  return () => {
    over = true;
    clearTimeout(timer);
    socket.close();
  };
}
