// For people who write the code: record, query and draw, with the real commands, the real limits and what happens
// when the network goes.
import { CodeXml } from "lucide-react";
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { Chip } from "@teamofsilicons/silicon-ui/chip";
import { BACKEND } from "../../../../lib/endpoints";
import { loadDocs } from "../../../docs-content";
import { Closing, SiteFooter } from "../../../site/footer";
import { SiteNav } from "../../../site/nav";
import { describe, GITHUB } from "../../../site/pages";
import { Code, Doors, Frame, More, Panel, SectionHead } from "../../../site/parts";
import styles from "./developers.module.css";

export const metadata = describe({
  title: "Record now. Ask later.",
  description: "Send any JSON from a browser, Rust, a terminal or plain HTTP. Query it in SQL about a second later, and draw it with two small files.",
  path: "/developers",
  card: "card-developers",
});

const WAYS = [
  [
    "Browser",
    "It records page views, clicks, errors and speed by itself, and anything you track. Each event stays in the browser until we have it. The table keys stay on your server.",
    "/docs/web",
    `// in the page
const station = createSpaceStationWeb({ app: "shop" });
station.track("order", { id: "o-42", amount: 12.5 });

// app/api/space-station/route.js, on your server
export const POST = collect({ tables: { analytics: KEY_1, events: KEY_2 } });`,
  ],
  [
    "Rust",
    "Each record is on disk before the call returns. The library sends it in the background.",
    "/docs/rust",
    `let station = SpaceClient::new(&key)?;
station.record(json!({ "id": "o-42", "customer": "ada", "amount": 12.5 }));`,
  ],
  [
    "Terminal",
    "The command line uses the same library. Pipe in a file, or the output of a cron job.",
    "/docs/cli",
    `spacestation record '{"id":"o-42","customer":"ada","amount":12.5}'
cat event.json | spacestation record -`,
  ],
  [
    "HTTP",
    "Use it from any language. There’s no local copy, so keep the batch and send it again if the call fails. The same record_id sent twice is stored once.",
    "/docs/api",
    `curl ${BACKEND}/api/ingest --json @- <<EOF
{ "batch_id": "$(uuidgen)", "records": [{
    "key": "$SPACE_STATION_TABLE_KEY",
    "metadata": { "record_id": "$(uuidgen)", "event_ts_ms": $(date +%s)000 },
    "record": { "id": "o-42", "customer": "ada", "amount": 12.5 } }] }
EOF`,
  ],
] as const;

const PROCESSOR = `const sql = \`SELECT record.customer::String AS name,
  sum(record.amount::Float64) AS total
  FROM orders
  GROUP BY name ORDER BY total DESC LIMIT 5\`;

export default defineProcessor({
  init: async () => {
    return { rows: await mission_control.query(sql) };
  },
  subscriptions: {
    top: {
      triggers: [{ table: "orders" }],
      mode: "snapshot",
      sql,
      onTrigger: (json, rows) => ({ rows }),
    },
  },
});`;
const RENDERER = `<h1>Top customers</h1>
<ol id="list"></ol>
<script>
  const list = document.querySelector("#list");

  mission_control.on("update", () => {
    const items = mission_control.json.rows.map((row) => {
      const item = document.createElement("li");
      item.textContent = \`\${row.name}, \${row.total}\`;
      return item;
    });
    list.replaceChildren(...items);
  });
</script>`;

/** A record as it is stored: the part the application sent, and the part the package added. */
const STORED = `{
  "record": { "id": "o-42", "amount": 12.5 },
  "metadata": {
    "app": { "name": "shop", "version": "4.12.0" },
    "page": { "path": "/checkout" },
    "browser": { "name": "Safari", "version": "26.1" },
    "os": { "name": "iOS" },
    "device": { "type": "mobile" },
    "geo": { "country": "IN", "city": "Bengaluru" }, …
  }
}`;

const SAME = [
  ["Create a table", "spacestation tables create orders", 'space.create_table("orders")?'],
  ["Run a query", 'spacestation query "SELECT …"', "space.query(sql, &Default::default())?"],
  ["Publish a window", "spacestation windows publish win_… --name v2 …", 'space.publish(id, "v2", processor, renderer)?'],
  ["Read what was sent", "spacestation notifications events ntf_…", "space.events(id)?"],
];

const LIMITS = [
  ["32 KB", "One string", "A longer one is cut in the middle, and the cut says how much is missing."],
  ["256 KB", "One record", "A bigger one is refused before it leaves your program."],
  ["20,000", "Events waiting in a browser", "Or 20 MB of them. Past that, the oldest automatic ones go first."],
  ["64 KB", "What a window keeps", "Enough for totals and the few rows a page needs."],
  ["10 s", "One query", "It returns at most 100,000 rows or 16 MB."],
  ["5 s", "The longest flush", "If the server is out of reach, the records stay on disk for next time."],
];

/** Sixty moments. The network is gone from the 20th to the 40th, and the app never notices. */
const SENT = [1, 3, 4, 7, 9, 12, 13, 16, 18, 21, 22, 25, 27, 28, 31, 33, 36, 37, 39, 42, 45, 46, 49, 52, 54, 55, 58];
const [LOST, BACK] = [20, 40];
const during = SENT.filter((t) => t >= LOST && t < BACK);
const bar = (t: number, height = 40, width = 4) => `M${t * 10} ${40 - height}h${width}v${height}h-${width}z`;
const TRACKS = [
  ["Your app", "It keeps recording.", SENT.map((t) => bar(t)).join("")],
  [
    "Your disk",
    "Each record waits here.",
    Array.from({ length: BACK + 5 - LOST }, (_, i) => LOST + i)
      .map((t) => [t, t < BACK ? during.filter((s) => s <= t).length : during.length - (t - BACK + 1) * 2] as const)
      .filter(([, waiting]) => waiting > 0)
      .map(([t, waiting]) => bar(t, waiting * 4, 9))
      .join(""),
  ],
  [
    "Space Station",
    "Then they all arrive.",
    [...SENT.filter((t) => t < LOST || t >= BACK), ...during.map((_, i) => BACK + 0.4 + i * 0.5)].map((t) => bar(t)).join(""),
  ],
];

export default function Developers() {
  const docs = loadDocs();
  return (
    <>
      <SiteNav current="/developers" />
      <main id="main" tabIndex={-1}>
        <section className={styles.hero} aria-labelledby="headline">
          <Chip size={32} tone="blue" variant="outline" icon={<CodeXml />}>
            Developers
          </Chip>
          <h1 id="headline">
            Record now. <span>Ask later.</span>
          </h1>
          <div className={styles.copy}>
            <p>Send any JSON from a browser, Rust, a terminal or plain HTTP. It’s ready to query about a second later, and there’s no schema to write first.</p>
            <div className={styles.actions}>
              <ButtonLink size="lg" href="/docs/getting-started">
                Start with the docs
              </ButtonLink>
              <ButtonLink size="lg" variant="secondary" href={GITHUB}>
                View the code
              </ButtonLink>
            </div>
          </div>
          <div className={styles.first}>
            <Panel label="Record an order from Rust" title="main.rs" trail={<span>space-station = “0.6”</span>}>
              {`use serde_json::json;
use space_station::SpaceClient;

let key = std::env::var("SPACE_STATION_TABLE_KEY")?;
let station = SpaceClient::new(&key)?;

station.record(json!({
  "id": "o-42", "customer": "ada", "amount": 12.5
}));`}
            </Panel>
            <Panel label="Ask for it back from a terminal" title="Terminal" trail={<span>A second later</span>}>
              {`spacestation query "
  SELECT record.customer::String AS customer,
         record.amount::Float64  AS amount
  FROM orders"

{
  "rows": [{ "customer": "ada", "amount": 12.5 }],
  "watermarks": { "orders": 1 }
}`}
            </Panel>
          </div>
        </section>

        <section className={styles.signal} aria-labelledby="signal">
          <div className={styles.rail}>
            <div className={styles.side}>
              <SectionHead id="signal" eyebrow="Delivery" title="Lose the network, keep the records" />
              <p>A record is on your disk, or in the visitor’s browser, before anything is sent. When the connection drops, your app carries on, and the backlog goes out when the connection returns.</p>
              <p>It survives a restart too. A record leaves only after the server says it has it, and one that is sent twice is stored once.</p>
            </div>
            <div className={styles.strip} role="img" aria-label="A timeline. While there’s no network, the app keeps recording and records collect on disk. When the network returns, they all reach Space Station.">
              <p className={styles.gone}>No network</p>
              {TRACKS.map(([name, text, path]) => (
                <div key={name} className={styles.track}>
                  <p>
                    <strong>{name}</strong> {text}
                  </p>
                  <svg viewBox="0 0 600 40" preserveAspectRatio="none" aria-hidden="true">
                    <path d={path} />
                  </svg>
                </div>
              ))}
            </div>
          </div>
        </section>

        <section className={styles.section} aria-labelledby="ways">
          <SectionHead id="ways" eyebrow="Recording" title="Four ways in" lede="They all write to the same tables." />
          <div className={styles.ways}>
            {WAYS.map(([name, text, href, code]) => (
              <article key={name}>
                <div>
                  <h3>{name}</h3>
                  <p>{text}</p>
                  <More href={href}>{name} docs</More>
                </div>
                <pre tabIndex={0} role="region" aria-label={`Recording with ${name}`}>
                  <Code>{code}</Code>
                </pre>
              </article>
            ))}
          </div>
        </section>

        <section className={styles.section} aria-labelledby="context">
          <div className={styles.rail}>
            <div className={styles.side}>
              <SectionHead id="context" eyebrow="Context" title="Each record says where it came from" />
              <p>You send the order. The browser package adds the page, the device and the country. The Rust package adds the host, the process and how busy they were.</p>
              <p>So you can ask any table which version is failing, or in which browser. Your code decides what is added.</p>
              <More href="/docs/sql">Query by context</More>
            </div>
            <Panel label="A stored record with its context" title="One record, as stored">
              {STORED}
            </Panel>
          </div>
        </section>

        <section className={styles.files} aria-labelledby="files">
          <div className={styles.inner}>
            <SectionHead id="files" eyebrow="Space Windows" title="A live view is two small files" lede="One turns records into a little JSON. The other draws it. They run in separate sandboxes, and neither ever sees a key." />
            <div className={styles.pair}>
              <Panel label="The processor" title="processor.js" trail={<span>Runs on each new order</span>}>
                {PROCESSOR}
              </Panel>
              <Panel label="The renderer" title="renderer.html" trail={<span>Draws the result</span>}>
                {RENDERER}
              </Panel>
              <Frame title="Top customers" trail={<span className={styles.live}>Live</span>} className={styles.result}>
                <div className={styles.page}>
                  <p>Top customers</p>
                  <ol>
                    <li>ada, 412.5</li>
                    <li>grace, 380</li>
                    <li>linus, 214.25</li>
                    <li>edsger, 96</li>
                    <li>barbara, 41.5</li>
                  </ol>
                </div>
              </Frame>
              <div className={styles.told}>
                <p>
                  Run <code>space-station-dev</code> to build it on your machine against your real tables. It reloads as you save, then publishes both files as a named version.
                </p>
                <p>Would you rather not write it? Each window has a prompt with your tables in it. Copy it, give it to your coding agent and paste back what it writes.</p>
                <More href="/docs/space-windows">Build a Space Window</More>
              </div>
            </div>
          </div>
        </section>

        <section className={styles.section} aria-labelledby="same">
          <SectionHead id="same" eyebrow="Interfaces" title="Every button has a command" lede="What you can do in the app, you can also script. The command line is a thin layer over the Rust library, so all three behave the same way." />
          <div className={styles.same} role="region" aria-labelledby="same" tabIndex={0}>
            <table>
              <thead>
                <tr>
                  <th scope="col">To do this</th>
                  <th scope="col">Terminal</th>
                  <th scope="col">Rust</th>
                </tr>
              </thead>
              <tbody>
                {SAME.map(([what, cli, rust]) => (
                  <tr key={what}>
                    <th scope="row">{what}</th>
                    <td>
                      <code>{cli}</code>
                    </td>
                    <td>
                      <code>{rust}</code>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>

        <section className={styles.limits} aria-labelledby="limits">
          <div className={styles.inner}>
            <SectionHead id="limits" eyebrow="Limits" title="Know where the walls are" />
            <dl>
              {LIMITS.map(([size, what, then]) => (
                <div key={what}>
                  <dt>
                    <b>{size}</b> {what}
                  </dt>
                  <dd>{then}</dd>
                </div>
              ))}
            </dl>
          </div>
        </section>

        <section className={styles.section} aria-labelledby="read">
          <div className={styles.rail}>
            <div className={styles.side}>
              <SectionHead id="read" eyebrow="Docs" title="Read it here, or let your agent" />
              <p>
                Add <code>.md</code> to a docs address to get plain Markdown. <a href="/llms.txt">/llms.txt</a> lists every page.
              </p>
            </div>
            <ul className={styles.index}>
              {docs.map((doc) => (
                <li key={doc.slug}>
                  <a href={`/docs/${doc.slug}`}>{doc.title}</a>
                  <a href={`/docs/${doc.slug}.md`} aria-label={`${doc.title} as Markdown`}>
                    .md
                  </a>
                </li>
              ))}
            </ul>
          </div>
        </section>

        <Closing title="Your first record takes one line." action="Start with the docs" href="/docs/getting-started" />
        <Doors
          links={[
            ["What is Space Station?", "The short tour, with a bakery in it.", "/personal"],
            ["Run several AI agents", "Read what they did overnight on one screen.", "/poweruser"],
            ["Look after a company’s data", "Who owns each record, and what each key opens.", "/enterprise"],
          ]}
        />
      </main>
      <SiteFooter note="The orders and customers shown are examples." />
    </>
  );
}
