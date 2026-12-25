// One small highlighter for every block of code on the public site. It runs while the page is built, never in the browser.
const TOKENS =
  /((?<!:)\/\/[^\n]*|(?:^|(?<=\s))#[^\n{\[]*|--\s[^\n]*|<!--.*?-->)|("(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|`[^`]*`)|\b(\d+(?:\.\d+)?)\b|\b(use|let|const|new|async|await|return|export|default|SELECT|FROM|WHERE|ORDER BY|GROUP BY|LIMIT|AS|AND|DESC|HAVING)\b/gm;
const KINDS = ["comment", "string", "number", "keyword"];

/** The code as runs of text, each with the kind of token it is, if it is one. */
export function runs(code: string): [text: string, kind?: string][] {
  const out: [string, string?][] = [];
  let at = 0;
  for (const m of code.matchAll(TOKENS)) {
    out.push([code.slice(at, m.index)], [m[0], KINDS[m.slice(1).findIndex((group) => group !== undefined)]]);
    at = m.index + m[0].length;
  }
  return [...out, [code.slice(at)]];
}
