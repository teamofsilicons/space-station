"use client";
// The main page's one live thing: place an order on the ground, watch it rise to the station and land in the window.
// Two orders send themselves on arrival; after that nothing moves until the visitor presses the button.
import { useEffect, useRef, useState } from "react";
import { ChipButton } from "@teamofsilicons/silicon-ui/chip";
import { Croissant } from "lucide-react";
import frame from "./parts.module.css";
import styles from "./orbit.module.css";

const MENU = [
  ["2 sourdough loaves", 14],
  ["6 cinnamon buns", 21],
  ["1 rye loaf", 8],
  ["3 baguettes", 12],
  ["1 focaccia", 11],
] as const;
const HOURS = [24, 46, 38, 62, 55, 80];
const clock = (minute: number) => `${9 + Math.floor(minute / 60)}:${String(minute % 60).padStart(2, "0")}`;
type Order = { id: number; item: string; price: number; at: string };
const order = (id: number): Order => ({ id, item: MENU[id % MENU.length][0], price: MENU[id % MENU.length][1], at: clock(41 + id * 2) });

export function Orbit({ shop }: { shop: string }) {
  const [orders, setOrders] = useState<Order[]>([order(3), order(2), order(1), order(0)]);
  const [signals, setSignals] = useState<number[]>([]);
  const next = useRef(4);
  const still = useRef(false);

  const land = (id: number) => {
    setSignals((all) => all.filter((s) => s !== id));
    setOrders((all) => [order(id), ...all]);
  };
  const send = () => {
    const id = next.current++;
    if (still.current) land(id);
    else setSignals((all) => [...all, id]);
  };

  useEffect(() => {
    still.current = matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (still.current || document.hidden) return;
    const timers = [900, 2900].map((ms) => setTimeout(send, ms));
    return () => timers.forEach(clearTimeout);
  }, []);

  const arrived = orders.length - 4;
  const total = 164 + orders.slice(0, arrived).reduce((sum, o) => sum + o.price, 0);
  return (
    <div className={styles.orbit}>
      <div className={`${frame.frame} ${styles.window}`} aria-hidden="true">
        <div className={frame.chrome}>
          <span>Today at the bakery</span>
          <span className={styles.live}>Live</span>
        </div>
        <div className={styles.body}>
          <div className={styles.today}>
            <p className={styles.total}>${total}</p>
            <p>{12 + arrived} orders</p>
            <div className={styles.bars}>
              {[...HOURS, Math.min(100, 30 + arrived * 12)].map((height, i) => (
                <i key={i} style={{ height: `${height}%` }} />
              ))}
            </div>
          </div>
          <ul className={styles.orders}>
            {orders.slice(0, 4).map((o) => (
              <li key={o.id} data-new={o.id > 3 || undefined}>
                <span>{o.item}</span>
                <span>${o.price}</span>
                <span>{o.at}</span>
              </li>
            ))}
          </ul>
        </div>
      </div>
      <div className={styles.beam} aria-hidden="true">
        {signals.map((id) => (
          <i key={id} onAnimationEnd={() => land(id)} />
        ))}
      </div>
      <div className={styles.ground}>
        <span>{shop}</span>
        <ChipButton size={32} tone="blue" icon={<Croissant />} onClick={send}>
          Place an order
        </ChipButton>
      </div>
      <p className={styles.said} role="status">
        {arrived > 0 && `${orders[0].item} for $${orders[0].price} arrived in the window. ${12 + arrived} orders today.`}
      </p>
    </div>
  );
}
