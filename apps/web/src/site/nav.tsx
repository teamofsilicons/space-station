// The one bar over every public page: the brand, the four audiences and the docs, and the way in. Plain links, no
// script. On a phone the links sit in a row of their own that tucks under the bar as the page scrolls.
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { Mark } from "../icons";
import { OPEN, PAGES, type Current } from "./pages";
import styles from "./nav.module.css";

export function SiteNav({ current }: { current?: Current }) {
  return (
    <>
      <a className={styles.skip} href="#main">
        Skip to content
      </a>
      <header className={styles.header}>
        <div className={styles.bar}>
          <a className={styles.brand} href="/">
            <Mark size={20} />
            Space Station
          </a>
          <nav className={styles.links} aria-label="Space Station">
            {PAGES.map((page) => (
              <a key={page.path} href={page.path} aria-current={current === page.path ? "page" : undefined}>
                {page.label}
              </a>
            ))}
          </nav>
          <div className={styles.actions}>
            <ButtonLink size="sm" href={OPEN}>
              Sign in
            </ButtonLink>
          </div>
        </div>
      </header>
    </>
  );
}
