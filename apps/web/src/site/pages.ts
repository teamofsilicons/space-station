// Who the public site speaks to, where everything lives, and the metadata every page shares.
import type { Metadata } from "next";

export const ORIGIN = "https://spacestation.teamofsilicons.com";
export const GITHUB = "https://github.com/teamofsilicons/space-station";
/** The workspace: it signs a visitor in when there is no session. */
export const OPEN = "/open";

export const PAGES = [
  { path: "/personal", label: "Personal" },
  { path: "/poweruser", label: "Power users" },
  { path: "/enterprise", label: "Enterprise" },
  { path: "/developers", label: "Developers" },
  { path: "/docs", label: "Docs" },
] as const;
export type Current = (typeof PAGES)[number]["path"];

/** One page's title, description, canonical address and social card. */
export function describe(page: { title: string; description: string; path: string; card?: string }): Metadata {
  const image = { url: `/site/${page.card || "card-personal"}.png`, width: 1200, height: 630, alt: page.title };
  return {
    title: page.title,
    description: page.description,
    alternates: { canonical: page.path },
    openGraph: { type: "website", siteName: "Space Station", title: page.title, description: page.description, url: page.path, images: [image] },
    twitter: { card: "summary_large_image", title: page.title, description: page.description, images: [image.url] },
  };
}
