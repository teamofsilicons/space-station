// Any address the site doesn't know: a station with nothing docked at it, and the ways back.
import type { Metadata } from "next";
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { SiteFooter } from "../../site/footer";
import { SiteNav } from "../../site/nav";
import styles from "./not-found.module.css";

export const metadata: Metadata = { title: "Page not found", robots: { index: false } };

export default function NotFound() {
  return (
    <>
      <SiteNav />
      <main id="main" tabIndex={-1} className={styles.lost}>
        <img src="/site/station.svg" alt="" width={192} height={87} />
        <h1>Nothing is docked here.</h1>
        <p>There’s no page at this address. The link may be old, or a letter may be missing.</p>
        <div className={styles.actions}>
          <ButtonLink size="lg" href="/">
            Go to the front page
          </ButtonLink>
          <ButtonLink size="lg" variant="secondary" href="/docs">
            Read the docs
          </ButtonLink>
        </div>
      </main>
      <SiteFooter />
    </>
  );
}
