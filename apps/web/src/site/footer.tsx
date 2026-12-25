// The end of every public page: one last way in, then where everything else lives.
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { Mark } from "../icons";
import { GITHUB, OPEN } from "./pages";
import styles from "./footer.module.css";

const COLUMNS = [
  ["For you", [["Personal", "/personal"], ["Power users", "/poweruser"], ["Enterprise", "/enterprise"], ["Developers", "/developers"]]],
  ["Build", [["Docs", "/docs"], ["HTTP API", "/docs/api"], ["Rust package", "/docs/rust"], ["GitHub", GITHUB], ["llms.txt", "/llms.txt"]]],
  ["Team of Silicons", [["Silicon Accounts", "https://accounts.teamofsilicons.com"], ["Silicon Apps", "https://apps.teamofsilicons.com"], ["Silicon UI", "https://ui.teamofsilicons.com"], ["Inspirations", "/inspirations"]]],
] as const;

export function Closing({ title, action = "Open Space Station", href = OPEN }: { title: string; action?: string; href?: string }) {
  return (
    <section className={styles.closing} aria-labelledby="closing">
      <Mark size={28} />
      <h2 id="closing">{title}</h2>
      <ButtonLink size="lg" href={href}>
        {action}
      </ButtonLink>
    </section>
  );
}

export function SiteFooter({ note }: { note?: string }) {
  return (
    <footer className={styles.footer}>
      <div className={styles.inner}>
        <div className={styles.about}>
          <p className={styles.brand}>
            <Mark size={18} /> Space Station
          </p>
          <p>Records, live windows and messages for people and AI agents. Open source under the MIT license.</p>
          {note && <p className={styles.note}>{note}</p>}
        </div>
        <nav className={styles.columns} aria-label="More">
          {COLUMNS.map(([title, links]) => (
            <div key={title}>
              <p>{title}</p>
              <ul>
                {links.map(([label, href]) => (
                  <li key={href}>
                    <a href={href}>{label}</a>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </nav>
      </div>
    </footer>
  );
}
