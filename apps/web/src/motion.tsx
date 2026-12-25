"use client";
// `motion/react` as this app bundles it (the alias is in next.config.ts). Silicon UI's components
// import the whole animation engine; here they render with Motion's small core at once and the engine
// follows by itself (motion-engine.ts), so no first paint waits for an animation.
import { createElement, type ComponentType } from "react";
import { LazyMotion, m, type FeatureBundle } from "framer-motion";
import type * as Engine from "./motion-engine";

export * from "framer-motion";

let engine: typeof Engine | undefined;
const load = (): Promise<FeatureBundle> => import("./motion-engine").then((e) => (engine = e).features);

const made = new Map<unknown, ComponentType>();
function lazy(tag: unknown, Part: ComponentType): ComponentType {
  const known = made.get(tag);
  if (known) return known;
  const Animated = (props: object) => createElement(LazyMotion, { features: engine?.features ?? load, children: createElement(Part, props) });
  made.set(tag, Animated);
  return Animated;
}

/** `motion.div`, `motion.create(Part)` and the rest, each fetching the engine the first time one is drawn. */
export const motion = new Proxy(
  {},
  {
    get: (_, tag) => (tag === "create" ? (Part: ComponentType) => lazy(Part, m.create(Part)) : lazy(tag, m[tag as "div"] as ComponentType)),
  },
);

/** Animates a value; until the engine is here the value goes straight to its target. */
export const animate = (...args: unknown[]) => {
  if (engine) return (engine.animate as (...a: unknown[]) => unknown)(...args);
  const [value, target, options] = args as [{ jump?: (to: unknown) => void } | undefined, unknown, { onUpdate?: (to: unknown) => void; onComplete?: () => void } | undefined];
  const end = Array.isArray(target) ? target.at(-1) : target;
  value?.jump?.(end);
  options?.onUpdate?.(end);
  options?.onComplete?.();
  return { stop() {}, cancel() {}, complete() {}, then: (done: () => void) => Promise.resolve().then(done) };
};
