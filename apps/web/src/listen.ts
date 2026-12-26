"use client";
// The live connection of whoever is signed in: notifications meant for them, as toasts, whatever page is
// open, and word of new records to whoever shows a table, so that no page has to ask for them. What fired
// while no station was open is on the Notifications page.
import { wsUrl } from "../lib/api";
import { store } from "./store";
import { say } from "./toasts";

const LASTED = 30_000;

/** Whether the backend can tell. While it cannot, a page asks by itself. */
export const connected = store(false);
const watched = new Map<string, Set<() => void>>();
let tell = (_: object) => {};
const subscribe = (table: string) => tell({ type: "subscribe", id: table, triggers: [{ table }] });

/** Calls `landed` when records land in `table`, and once after each connection, for what nobody told. */
export function watch(table: string, landed: () => void) {
  const all = watched.get(table) ?? new Set();
  all.add(landed);
  if (all.size === 1) (watched.set(table, all), subscribe(table));
  return () => {
    all.delete(landed);
    if (!all.size) (watched.delete(table), tell({ type: "unsubscribe", id: table }));
  };
}

/** Listens until the returned function is called; `show` opens the Notifications page. */
export function listen(show: () => void) {
  let socket: WebSocket, timer: ReturnType<typeof setTimeout>;
  let wait = 1000,
    over = false;
  const connect = () => {
    const since = Date.now();
    const mine = (socket = new WebSocket(wsUrl()));
    socket.onopen = () => {
      tell = (frame) => mine.readyState === WebSocket.OPEN && mine.send(JSON.stringify(frame));
      watched.forEach((_, table) => subscribe(table));
      connected.set(true);
    };
    socket.onmessage = (e) => {
      const m = JSON.parse(e.data);
      if (m.type === "notification") say({ key: m.event_id, title: m.name, text: m.text, tone: "note", action: { label: "Open", run: show } });
      if (m.type === "trigger" || m.type === "subscribed") watched.get(m.id)?.forEach((landed) => landed());
      // A store that is away for a moment refuses a subscription too.
      if (m.type === "error") setTimeout(() => watched.has(m.id) && subscribe(m.id), 10_000);
    };
    socket.onclose = (e) => {
      if (over) return;
      connected.set(false);
      // 4xxx: this session is refused, and asking again would not change that.
      if (e.code >= 4000) return;
      wait = Date.now() - since > LASTED ? 1000 : Math.min(wait * 2, 60_000);
      timer = setTimeout(connect, wait * (0.5 + Math.random() / 2));
    };
  };
  connect();
  return () => {
    over = true;
    connected.set(false);
    clearTimeout(timer);
    socket.close();
  };
}
