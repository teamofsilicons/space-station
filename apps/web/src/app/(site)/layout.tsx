// The document of the public site: server-rendered pages on Silicon UI's tokens, without the
// station's code or styles. The station has its own root layout beside this one.
import type { Metadata, Viewport } from "next";
import "@teamofsilicons/silicon-ui/styles.css";
import { allo } from "../../fonts";
import { ORIGIN } from "../../site/pages";
import "../../site/site.css";

export const metadata: Metadata = {
  metadataBase: new URL(ORIGIN),
  title: { default: "Space Station", template: "%s · Space Station" },
  description: "Live windows and messages for the things you run, for people and AI agents.",
  icons: { icon: { url: "/brand/mark.svg", type: "image/svg+xml" } },
};
export const viewport: Viewport = { themeColor: "#fcfcfc", colorScheme: "light" };

// The pages are static files, so the browser may fetch the next one as soon as a link is pointed at.
const AHEAD = JSON.stringify({ prefetch: [{ where: { href_matches: ["/personal", "/poweruser", "/enterprise", "/developers", "/docs", "/docs/*"] }, eagerness: "moderate" }] });

export default function SiteLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en" className={allo.variable} data-theme="light">
      <body>
        {children}
        <script type="speculationrules" dangerouslySetInnerHTML={{ __html: AHEAD }} />
      </body>
    </html>
  );
}
