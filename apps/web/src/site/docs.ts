// The documentation as the public site shows it: docs/*.md with an address on every heading, coloured code, and
// tables that scroll by themselves on a phone. Also the same files as plain Markdown.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { loadDocs, type DocEntry } from "../docs-content";
import { runs } from "./code";

export type Page = DocEntry & { description: string; sections: { id: string; title: string }[] };

const ENTITIES: Record<string, string> = { "&lt;": "<", "&gt;": ">", "&quot;": '"', "&#39;": "'", "&amp;": "&" };
const plain = (html: string) => html.replace(/<[^>]+>/g, "").replace(/&(?:lt|gt|quot|#39|amp);/g, (entity) => ENTITIES[entity]);
const escape = (text: string) => text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
const slug = (title: string) => title.toLowerCase().replace(/[^a-z0-9 -]/g, "").trim().replace(/ +/g, "-");

/** The first paragraph's opening sentences, as far as a search result shows them. */
function opening(html: string) {
  const text = plain(/<p>([\s\S]*?)<\/p>/.exec(html)?.[1] || "").replace(/\s+/g, " ");
  let out = "";
  for (const sentence of text.split(/(?<=[.:]) /)) {
    if (out && out.length + sentence.length > 158) break;
    out += (out && " ") + sentence;
  }
  return out.replace(/:$/, ".");
}

export function page(doc: DocEntry): Page {
  const sections: Page["sections"] = [];
  const html = doc.html
    .replace(/<h([23])>([\s\S]*?)<\/h\1>/g, (_, level: string, inner: string) => {
      const id = /<a id="([^"]+)"><\/a>/.exec(inner)?.[1] || slug(plain(inner));
      const title = inner.replace(/<a id="[^"]+"><\/a>/, "");
      if (level === "2") sections.push({ id, title: plain(title) });
      return `<h${level} id="${id}">${title}</h${level}>`;
    })
    .replace(/<pre><code[^>]*>([\s\S]*?)<\/code><\/pre>/g, (_, code: string) => {
      const coloured = runs(plain(code)).map(([text, kind]) => (kind ? `<span data-code="${kind}">${escape(text)}</span>` : escape(text)));
      return `<pre tabindex="0"><code>${coloured.join("")}</code></pre>`;
    })
    .replace(/<table>[\s\S]*?<\/table>/g, (table) => `<div data-table tabindex="0" role="group" aria-label="Table">${table.replace(/<thead>\s*<tr>(?:\s*<th><\/th>)+\s*<\/tr>\s*<\/thead>/, "")}</div>`);
  return { ...doc, html, sections, description: opening(doc.html) };
}

export const pages = () => loadDocs().map(page);

/** The answer to `/docs/<slug>.md`: the file as it was written. */
export const markdown = (name: string) => () =>
  new Response(readFileSync(join(process.cwd(), "docs", `${name}.md`), "utf8"), { headers: { "Content-Type": "text/markdown; charset=utf-8" } });
