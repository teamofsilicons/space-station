// The public site is static files on the CDN, each at its own address; the station is one page behind
// `/`, `/open` and `/a/…`. Nothing here leads to the backend: pages call it at its own address.
import type { NextConfig } from "next";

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
    // A visitor meets the public site at `/`, straight from the CDN; whoever signed in here gets
    // the station there. The session itself is a cookie of the backend's, which is not sent here:
    // `ss_here` only says that there is one (src/main.tsx).
    beforeFiles: [
      { source: "/", missing: [{ type: "cookie", key: "ss_here" }], destination: "/personal" },
      { source: "/", destination: "/station" },
    ],
    afterFiles: [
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
  ],
};

export default config;
