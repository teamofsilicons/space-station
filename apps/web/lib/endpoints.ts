// The one place that spells out a teamofsilicons.com address. Browsers call `backend.<app>`; people
// open pages at `<app>`.

export const SITE = "https://spacestation.teamofsilicons.com";
export const BACKEND = "https://backend.spacestation.teamofsilicons.com";
/** Pages of the other apps, for people to open. */
export const ACCOUNTS = "https://accounts.teamofsilicons.com";
export const APPS = "https://apps.teamofsilicons.com";
export const SILICON_UI = "https://ui.teamofsilicons.com";

declare global {
  interface Window {
    STATION_BACKEND?: string;
  }
}

/**
 * Where Space Station's API is. The site's server reads `SILICON_SPACESTATION_BACKEND_URL` for each
 * document it renders, so one build serves any company, and hands it to the page in `_document.tsx`.
 */
export function backendUrl(): string {
  if (typeof window !== "undefined") return window.STATION_BACKEND!;
  const url = new URL(process.env.SILICON_SPACESTATION_BACKEND_URL || (process.env.NODE_ENV === "production" ? BACKEND : "http://localhost:8080"));
  if (url.protocol !== "https:" && !["localhost", "127.0.0.1", "[::1]"].includes(url.hostname) && !url.hostname.endsWith(".localhost"))
    throw new Error("SILICON_SPACESTATION_BACKEND_URL must be https, or this machine");
  return url.origin;
}
