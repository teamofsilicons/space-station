// What the public pages share: section headings, links onward, and the frames that product pictures sit in.
import type { ReactNode } from "react";
import { ArrowRight, ArrowUpRight } from "lucide-react";
import { runs } from "./code";
import styles from "./parts.module.css";

const cx = (...names: (string | false | undefined)[]) => names.filter(Boolean).join(" ");

export function SectionHead(p: { id: string; eyebrow: string; title: string; lede?: ReactNode; centered?: boolean }) {
  return (
    <div className={cx(styles.head, p.centered && styles.centered)}>
      <p className={styles.eyebrow}>{p.eyebrow}</p>
      <h2 id={p.id}>{p.title}</h2>
      {p.lede && <p className={styles.lede}>{p.lede}</p>}
    </div>
  );
}

/** An underlined link with an arrow: onward in this site, or up and out of it. */
export function More({ href, children }: { href: string; children: ReactNode }) {
  const Arrow = href.startsWith("http") ? ArrowUpRight : ArrowRight;
  return (
    <a className={styles.more} href={href}>
      {children} <Arrow size={15} aria-hidden="true" />
    </a>
  );
}

/** A picture of the product: a small frame with a title, hidden from assistive technology and from the keyboard. */
export function Frame(p: { title: string; trail?: ReactNode; className?: string; children: ReactNode }) {
  return (
    <div className={cx(styles.frame, p.className)} aria-hidden="true" inert>
      <div className={styles.chrome}>
        <span>{p.title}</span>
        {p.trail}
      </div>
      {p.children}
    </div>
  );
}

/** Code, coloured on the server. */
export function Code({ children }: { children: string }) {
  return <code className={styles.code}>{runs(children).map(([text, kind], i) => (kind ? <span key={i} data-code={kind}>{text}</span> : text))}</code>;
}

/** A dark panel of code or commands: real text, selectable, and scrollable from the keyboard. */
export function Panel(p: { label: string; title?: string; trail?: ReactNode; className?: string; children: string }) {
  return (
    <figure className={cx(styles.panel, p.className)} data-sky="night">
      {p.title && (
        <figcaption className={styles.chrome}>
          <span>{p.title}</span>
          {p.trail}
        </figcaption>
      )}
      <pre tabIndex={0} role="region" aria-label={p.label}>
        <Code>{p.children}</Code>
      </pre>
    </figure>
  );
}

/** The way from one audience's page to the others. */
export function Doors({ links }: { links: [title: string, text: string, href: string][] }) {
  return (
    <nav className={styles.doors} aria-label="Other ways to use Space Station">
      {links.map(([title, text, href]) => (
        <a key={href} href={href}>
          <strong>{title}</strong>
          <span>{text}</span>
          <ArrowRight size={18} aria-hidden="true" />
        </a>
      ))}
    </nav>
  );
}
