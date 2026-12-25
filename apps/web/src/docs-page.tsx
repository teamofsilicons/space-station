"use client";
// The documentation inside the station, as a tab. Its text is one static file, fetched the first time
// something needs it (this page, or the search); a link between documents stays in the tab.
import { useEffect } from "react";
import type { DocEntry } from "./docs-content";
import { store, useStore } from "./store";
import { useTab, useTitle } from "./tab";
import { ErrorText, Loading } from "./ui";

const docs = store<DocEntry[] | Error | undefined>(undefined);
let asked = false;
export function useDocs() {
  useEffect(() => {
    if (asked) return;
    asked = true;
    fetch("/docs.json")
      .then((r) => (r.ok ? r.json() : Promise.reject(new Error("The documentation could not be fetched."))))
      .then(docs.set, (e) => ((asked = false), docs.set(e as Error)));
  }, []);
  return useStore(docs);
}

export function DocsPage() {
  const tab = useTab();
  const all = useDocs();
  const slug = tab.route.id || "getting-started";
  const base = `/a/${tab.route.actor}/docs/`;
  useTitle(Array.isArray(all) ? all.find((d) => d.slug === slug)?.title : "Docs");
  return <div className="page-body">{Array.isArray(all) ? <Doc docs={all} slug={slug} base={base} go={(s) => tab.go(base + s)} /> : all ? <ErrorText message={all.message} /> : <Loading lines={8} />}</div>;
}

function Doc(p: { docs: DocEntry[]; slug: string; base: string; go: (slug: string) => void }) {
  const doc = p.docs.find((d) => d.slug === p.slug);
  const follow = (e: React.MouseEvent, slug: string) => {
    if (e.metaKey || e.ctrlKey || e.shiftKey || e.button !== 0) return;
    e.preventDefault();
    p.go(slug);
  };
  return (
    <div className="doc">
      <nav className="doc-nav" aria-label="Documentation">
        {p.docs.map((d) => (
          <a key={d.slug} href={p.base + d.slug} aria-current={d.slug === p.slug ? "page" : undefined} className={d.slug === p.slug ? "on" : undefined} onClick={(e) => follow(e, d.slug)}>
            {d.title}
          </a>
        ))}
      </nav>
      <article
        className="prose"
        dangerouslySetInnerHTML={{ __html: doc?.html || "<h1>Document not found</h1>" }}
        onClick={(e) => {
          const m = /^\/docs\/([a-z0-9-]+)/.exec((e.target as HTMLElement).closest("a")?.getAttribute("href") || "");
          if (m) follow(e, m[1]);
        }}
      />
    </div>
  );
}
