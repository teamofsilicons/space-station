import type { MetadataRoute } from "next";
import { SLUGS } from "../docs-content";
import { ORIGIN } from "../site/pages";

// The personal page is what `/` shows, so it's listed once, as `/`.
export default function sitemap(): MetadataRoute.Sitemap {
  return ["/", "/poweruser", "/enterprise", "/developers", "/inspirations", ...SLUGS.map((slug) => `/docs/${slug}`)].map((path) => ({ url: ORIGIN + path }));
}
