// The documentation for anyone, signed in or not: one static page for each file in docs/, in reading order.
import type { Metadata } from "next";
import { notFound } from "next/navigation";
import { ArrowLeft, ArrowRight, ChevronDown } from "lucide-react";
import { SLUGS } from "../../../../docs-content";
import { pages } from "../../../../site/docs";
import { SiteFooter } from "../../../../site/footer";
import { SiteNav } from "../../../../site/nav";
import { describe, GITHUB } from "../../../../site/pages";
import styles from "./docs.module.css";

type Props = { params: Promise<{ slug?: string[] }> };

export const dynamicParams = false;
export const generateStaticParams = () => [{ slug: [] }, ...SLUGS.map((slug) => ({ slug: [slug] }))];

/** The document at this address and its neighbours; `/docs` is the first of them. */
async function read({ params }: Props) {
  const { slug = [SLUGS[0]] } = await params;
  const docs = pages();
  const at = slug.length === 1 ? docs.findIndex((doc) => doc.slug === slug[0]) : -1;
  if (at < 0) notFound();
  return { docs, doc: docs[at], before: docs[at - 1], after: docs[at + 1] };
}

export async function generateMetadata(props: Props): Promise<Metadata> {
  const { doc } = await read(props);
  const shared = describe({ title: doc.title, description: doc.description, path: `/docs/${doc.slug}`, card: "card-developers" });
  return { ...shared, alternates: { ...shared.alternates, types: { "text/markdown": `/docs/${doc.slug}.md` } } };
}

export default async function Docs(props: Props) {
  const { docs, doc, before, after } = await read(props);
  const list = (
    <ul>
      {docs.map(({ slug, title }) => (
        <li key={slug}>
          <a href={`/docs/${slug}`} aria-current={slug === doc.slug ? "page" : undefined}>
            {title}
          </a>
        </li>
      ))}
    </ul>
  );
  return (
    <>
      <SiteNav current="/docs" />
      <div className={styles.layout}>
        <details className={styles.menu}>
          <summary>
            {doc.title} <ChevronDown size={18} aria-hidden="true" />
          </summary>
          <nav aria-label="Documentation menu">{list}</nav>
        </details>
        <nav className={styles.contents} aria-label="Documentation">
          {list}
        </nav>
        <main id="main" tabIndex={-1} className={styles.main}>
          <article className={styles.prose} dangerouslySetInnerHTML={{ __html: doc.html }} />
          <p className={styles.source}>
            <a href={`/docs/${doc.slug}.md`}>This page as Markdown</a>
            <a href={`${GITHUB}/blob/main/apps/web/docs/${doc.slug}.md`}>Suggest a change on GitHub</a>
          </p>
          <nav className={styles.turn} aria-label="Next and previous">
            {before && (
              <a href={`/docs/${before.slug}`} rel="prev">
                <span>
                  <ArrowLeft size={14} aria-hidden="true" /> Previous
                </span>
                {before.title}
              </a>
            )}
            {after && (
              <a href={`/docs/${after.slug}`} rel="next">
                <span>
                  Next <ArrowRight size={14} aria-hidden="true" />
                </span>
                {after.title}
              </a>
            )}
          </nav>
        </main>
        {doc.sections.length > 1 && (
          <nav className={styles.sections} aria-labelledby="sections">
            <p id="sections">On this page</p>
            <ul>
              {doc.sections.map(({ id, title }) => (
                <li key={id}>
                  <a href={`#${id}`}>{title}</a>
                </li>
              ))}
            </ul>
          </nav>
        )}
      </div>
      <SiteFooter />
    </>
  );
}
