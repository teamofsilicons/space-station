import type { MetadataRoute } from "next";
import { ORIGIN } from "../site/pages";

// The workspace is behind a sign-in, so there is nothing in it to read.
export default function robots(): MetadataRoute.Robots {
  return { rules: { userAgent: "*", allow: "/", disallow: ["/api/", "/a/", "/open"] }, sitemap: `${ORIGIN}/sitemap.xml` };
}
