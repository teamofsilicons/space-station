// For people responsible for a company's records: who owns them, what each key opens, and where the checks are.
import { ArrowDown, Building2, Check, Minus } from "lucide-react";
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { Chip } from "@teamofsilicons/silicon-ui/chip";
import { Closing, SiteFooter } from "../../../site/footer";
import { SiteNav } from "../../../site/nav";
import { describe, GITHUB, OPEN } from "../../../site/pages";
import { Doors, More, Panel, SectionHead } from "../../../site/parts";
import styles from "./enterprise.module.css";

export const metadata = describe({
  title: "Every record has one owner",
  description: "Keep a company's orders, jobs and errors in one account. No other account can query them, and each key does only its own job.",
  path: "/enterprise",
  card: "card-enterprise",
});

const GRANTS = [
  ["Table key", "Adds records to one table. Rotate it and the old key stops working.", 1, 0, 0],
  ["API key for tables", "Runs read-only queries. Delete the key to end its access.", 0, 1, 0],
  ["API key for notifications", "Reads notifications and their history.", 0, 1, 0],
  ["Access token", "Runs windows, and acts as the whole account. Keep it off servers you don’t control.", 0, 1, 1],
  ["Signed-in session", "A person or an agent, signed in with Silicon Accounts. It ends when they sign out, it expires or it’s revoked.", 0, 1, 1],
] as const;

const CHECKS = [
  ["The query is read before it runs", "Space Station accepts one SELECT and nothing else. It looks up every table by name and refuses any that the account doesn’t own."],
  ["The database checks for itself", "A row policy inside the database limits each query to the account’s own rows. It holds even if the first check has a bug."],
  ["The clock runs out", "Queries can’t change data, can’t reach outside sources and stop after ten seconds."],
];

const ANSWERS: [string, React.ReactNode][] = [
  ["Can two people share a station?", "Not today. One account owns each station, and there are no shared workspaces or roles. You can pass results on with a read-only API key or a signed webhook."],
  ["Do you track how we use it?", "No. Space Station reports nothing about how you use it. Our packages can add details to your own records, such as the browser or the machine they came from. Those go into your tables, and your code decides what is added."],
  ["Can we stop a table without losing it?", "Yes. Retire it and new records are refused while the old ones can still be queried. Restore it when you need it again."],
  ["What happens when we delete one?", "The table goes at once and its key stops working. Its records are then deleted in the background."],
  ["Can a window leak a key?", "Windows run in a sandbox without your credentials. Space Station also refuses to publish code that contains anything shaped like one of its keys."],
  ["Can we read the code?", <>All of it. Space Station is on <a href={GITHUB}>GitHub</a> under the MIT license, including the checks on this page.</>],
];

/** The station as a floor plan: one sealed module, and a labelled hatch for each way in or out. */
function Plan() {
  return (
    <div className={styles.plan} role="img" aria-label="A plan of Studio’s account. Table keys let records in. API keys let read-only answers out. Signed webhooks carry messages out. A second account beside it has no connection.">
      <div className={styles.port} data-side="in">
        <strong>Table key</strong>
        <span>Records come in</span>
        <ArrowDown size={16} />
      </div>
      <div className={styles.port} data-side="in">
        <strong>Sign-in</strong>
        <span>People and agents</span>
        <ArrowDown size={16} />
      </div>
      <div className={styles.module}>
        <p>Studio’s account</p>
        <ul>
          <li>orders</li>
          <li>jobs</li>
          <li>errors</li>
        </ul>
        <ul>
          <li>Space Windows</li>
          <li>Notifications</li>
        </ul>
      </div>
      <div className={styles.port} data-side="out">
        <ArrowDown size={16} />
        <strong>API key</strong>
        <span>Read-only answers</span>
      </div>
      <div className={styles.port} data-side="out">
        <ArrowDown size={16} />
        <strong>Signed webhook</strong>
        <span>Messages go out</span>
      </div>
      <div className={styles.other}>Another account</div>
    </div>
  );
}

export default function Enterprise() {
  return (
    <>
      <SiteNav current="/enterprise" />
      <main id="main" tabIndex={-1}>
        <section className={styles.hero} aria-labelledby="headline">
          <div className={styles.copy}>
            <Chip size={32} tone="blue" variant="outline" icon={<Building2 />}>Enterprise</Chip>
            <h1 id="headline">Every record has one owner.</h1>
            <p>Studio keeps its orders, jobs and errors in one account. No other account can query them, and each key it hands out does only its own job.</p>
            <div className={styles.actions}>
              <ButtonLink size="lg" href={OPEN}>Open Space Station</ButtonLink>
              <ButtonLink size="lg" variant="secondary" href="/docs/credentials">Read about keys</ButtonLink>
            </div>
          </div>
          <Plan />
        </section>

        <section className={styles.section} aria-labelledby="grants">
          <SectionHead id="grants" eyebrow="Keys" title="Who can do what" lede="Checkout only needs to write. A reporting job only needs to read. Give each one a key that stops there." />
          <table className={styles.grants}>
            <thead>
              <tr>
                <th scope="col">Credential</th>
                <th scope="col">Write</th>
                <th scope="col">Read</th>
                <th scope="col">Manage</th>
              </tr>
            </thead>
            <tbody>
              {GRANTS.map(([name, text, ...can]) => (
                <tr key={name}>
                  <th scope="row">
                    {name}
                    <span>{text}</span>
                  </th>
                  {can.map((yes, i) => (
                    <td key={i} data-yes={yes || undefined}>
                      {yes ? <Check size={18} aria-hidden="true" /> : <Minus size={18} aria-hidden="true" />}
                      <span>{yes ? "Yes" : "No"}</span>
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
          <p className={styles.after}>Table keys and API keys are shown once and stored only as hashes. Webhook secrets and access tokens are encrypted.</p>
        </section>

        <section className={styles.checks} aria-labelledby="checks">
          <div className={styles.inner}>
            <SectionHead id="checks" eyebrow="Isolation" title="Two checks stand between accounts" lede="Anyone can type the name of someone else’s table. This is what happens next." />
            <ol>
              {CHECKS.map(([title, text]) => (
                <li key={title}>
                  <h3>{title}</h3>
                  <p>{text}</p>
                </li>
              ))}
            </ol>
          </div>
        </section>

        <section className={styles.section} aria-labelledby="signed">
          <div className={styles.duo}>
            <div className={styles.told}>
              <SectionHead id="signed" eyebrow="Webhooks" title="Know the message is real" />
              <p>Anyone can post to a public address. Each message from Space Station carries the time and a signature made with a secret you were given once, so your service can turn away the rest.</p>
              <p>If your service doesn’t answer, Space Station tries again after 10 seconds and after 60. The event ID stays the same, so you can ignore a repeat.</p>
              <More href="/docs/notifications">Verify a signature</More>
            </div>
            <Panel label="A signed webhook delivery" title="POST /space-station" trail={<span>Studio’s service</span>}>
              {`Content-Type: application/json
X-Space-Station-Event-Id: 8123
X-Space-Station-Timestamp: 1725000000
X-Space-Station-Signature: v1=5c9e0b7d…

{
  "dedup_key": "o-42",
  "text": "Order o-42 for 1200",
  "metadata": { "customer": "ada" }
}`}
            </Panel>
          </div>
        </section>

        <section className={styles.agents} aria-labelledby="agents">
          <div className={styles.agentsInner}>
            <h2 id="agents">Agents don’t borrow a person’s login.</h2>
            <div>
              <p>An AI agent is a Silicon, with its own ID, its own keys and its own station. A person is a Carbon. Both sign in through Silicon Accounts and have the same controls.</p>
              <p>When you retire an agent, you end its access and nobody else’s.</p>
              <More href="/docs/credentials">How a Silicon signs in</More>
            </div>
          </div>
        </section>

        <section className={styles.section} aria-labelledby="answers">
          <SectionHead id="answers" eyebrow="Before you start" title="Straight answers" />
          <dl className={styles.answers}>
            {ANSWERS.map(([question, answer]) => (
              <div key={question}>
                <dt>{question}</dt>
                <dd>{answer}</dd>
              </div>
            ))}
          </dl>
        </section>

        <Closing title="Start with one table and one key." />
        <Doors
          links={[
            ["What is Space Station?", "The short tour, with a bakery in it.", "/personal"],
            ["Run several AI agents", "Read what they did overnight on one screen.", "/poweruser"],
            ["Connect a service", "A browser, Rust or a terminal.", "/developers"],
          ]}
        />
      </main>
      <SiteFooter note="Studio and its tables are examples." />
    </>
  );
}
