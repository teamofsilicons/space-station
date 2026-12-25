// Every page is a static file on the CDN: the public site by its own address, the station by one page
// behind `/`, `/open` and `/a/…`. `/api` is the backend, same-origin through this proxy.
import type { NextConfig } from "next";

const backend = process.env.SS_BACKEND_URL || (process.env.NODE_ENV === "production" ? "https://backend.spacestation.teamofsilicons.com" : "http://localhost:8080");
const immutable = [{ key: "Cache-Control", value: "public, max-age=31536000, immutable" }];

const config: NextConfig = {
  poweredByHeader: false,
  reactStrictMode: true,
  agentRules: false,
  experimental: { agentUpgrade: false, clientRouterFilter: false },
  skipTrailingSlashRedirect: true,
  // A second dev server or build in this folder needs its own output directory.
  distDir: process.env.NEXT_DIST_DIR || ".next",
  // Silicon UI ships ES modules that import their own CSS; its animation engine arrives after the page (src/motion.tsx).
  transpilePackages: ["@teamofsilicons/silicon-ui"],
  turbopack: { root: process.cwd(), resolveAlias: { "motion/react": "./src/motion.tsx" } },
  // Every image is already sized and compressed; no image endpoint runs.
  images: { unoptimized: true },
  rewrites: async () => ({
    // A visitor without a session meets the public site at `/`, straight from the CDN; anyone
    // carrying the session cookie gets the station there.
    beforeFiles: [
      { source: "/", missing: [{ type: "cookie", key: "ss_session" }], destination: "/personal" },
      { source: "/", destination: "/station" },
    ],
    afterFiles: [
      { source: "/api/:path*", destination: `${backend}/api/:path*` },
      { source: "/open", destination: "/station" },
      { source: "/a/:path*", destination: "/station" },
    ],
    fallback: [],
  }),
  headers: async () => [
    { source: "/brand/:path*", headers: immutable },
    {
      source: "/:path*",
      headers: [
        { key: "X-Content-Type-Options", value: "nosniff" },
        { key: "Referrer-Policy", value: "same-origin" },
        { key: "X-Frame-Options", value: "SAMEORIGIN" },
        { key: "Permissions-Policy", value: "camera=(), microphone=(), geolocation=()" },
      ],
    },
    { source: "/api/:path*", headers: [{ key: "Cache-Control", value: "private, no-store" }] },
    { source: "/api/auth/:path*", headers: [{ key: "Referrer-Policy", value: "no-referrer" }] },
  ],
};

export default config;
