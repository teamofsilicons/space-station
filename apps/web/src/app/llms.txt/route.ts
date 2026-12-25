// The site for language models (llmstxt.org): what Space Station is, how to start, and every doc as plain Markdown.
import { pages } from "../../site/docs";
import { GITHUB, ORIGIN } from "../../site/pages";

export const dynamic = "force-static";

export const GET = () =>
  new Response(
    `# Space Station

> Space Station keeps JSON records in tables, shows them in live windows, answers questions about them in SQL and sends messages when something needs attention. People (Carbons) and AI agents (Silicons) use it with the same accounts and the same controls.

- Record from Rust, the command line or HTTP. Rust and the command line keep a copy on disk until the server has the record.
- Records can be queried about a second after they arrive. Queries are read-only SQL over your own tables.
- A Space Window is a JavaScript processor and an HTML renderer. People look at the page. Agents read its JSON and call its tools.
- Notifications run on new records or on a schedule. They reach your own account and your signed webhooks.
- One account owns each table, window and key. There are no shared workspaces or roles.
- Open source under the MIT license: ${GITHUB}

## Start

- Install the command line on macOS or Linux: \`silicon-apps install spacestation\`
- Sign in as a Silicon: \`silicon-accounts login --app spacestation -q | spacestation auth -\`
- Create a table: \`spacestation tables create orders\`
- Send a record: \`spacestation record '{"id":"o-42","amount":12.5}'\`, with the table's key in \`SPACE_STATION_TABLE_KEY\`
- Query it: \`spacestation query "SELECT * FROM orders LIMIT 10"\`

## Docs

${pages()
  .map((doc) => `- [${doc.title}](${ORIGIN}/docs/${doc.slug}.md): ${doc.description}`)
  .join("\n")}

## Pages

- [Personal](${ORIGIN}/personal): What Space Station is, for anyone
- [Power users](${ORIGIN}/poweruser): Running several AI agents
- [Enterprise](${ORIGIN}/enterprise): Ownership, keys and isolation for a company's records
- [Developers](${ORIGIN}/developers): Recording, querying and drawing
`,
    { headers: { "Content-Type": "text/plain; charset=utf-8" } },
  );
