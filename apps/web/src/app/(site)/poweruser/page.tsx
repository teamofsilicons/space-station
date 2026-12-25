// For people who run several agents: a night's work on one screen, the same window for people and agents, and
// questions that keep watch.
import { ChevronDown, Moon } from "lucide-react";
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { Chip } from "@teamofsilicons/silicon-ui/chip";
import { Closing, SiteFooter } from "../../../site/footer";
import { SiteNav } from "../../../site/nav";
import { describe, OPEN } from "../../../site/pages";
import { Code, Doors, Frame, More, Panel, SectionHead } from "../../../site/parts";
import styles from "./poweruser.module.css";

export const metadata = describe({
  title: "Your agents work nights",
  description: "Give each AI agent a table to write in, and read the whole night on one screen. Query it in SQL, or let a question keep watch.",
  path: "/poweruser",
  card: "card-poweruser",
});

/** The night, 22:00 to 07:00, in minutes from its start. */
const SHIFT = 540;
const HOURS = ["22", "23", "00", "01", "02", "03", "04", "05", "06", "07"];
const NIGHT = [
  ["Scout", [[8, 62, "Tests"], [84, 214, "Package updates"], [236, 262, ""], [350, 498, "Changelog"]]],
  ["Atlas", [[0, 44, "Mail"], [132, 196, "Mail"], [300, 316, "", "failed"], [404, 470, "Mail"]]],
  ["Backup", [[180, 238, "Photos"], [420, 446, ""]]],
] as const;

const WATCHES = [
  {
    ask: "Tell me when a job fails.",
    text: "It runs when a failed job arrives. Each job is reported once.",
    when: "scoutlog, where record.state::String = 'failed'",
    sql: "SELECT toString(record_id) AS dedup_key,\n       concat(record.job::String, ' failed') AS text,\n       map('job', record.job::String) AS metadata\nFROM scoutlog\nWHERE record.state::String = 'failed'",
    to: "@c:alex",
    cooldown: "10m",
  },
  {
    ask: "Tell me when Scout goes quiet.",
    text: "It runs every hour and looks for silence. After one message, it stays quiet for three hours.",
    when: "schedule 0 * * * *",
    sql: "SELECT 'quiet' AS dedup_key,\n       'Scout has written nothing for an hour' AS text,\n       map() AS metadata\nFROM scoutlog\nHAVING countIf(registered_ts_ms > toUnixTimestamp64Milli(now64()) - 3600000) = 0",
    to: "@c:alex",
    cooldown: "3h",
  },
  {
    ask: "Hand the failure to another agent.",
    text: "A signed message goes to an address you own, so a script or an agent can pick the job up.",
    when: "scoutlog, where record.state::String = 'failed'",
    sql: "SELECT record.job::String AS dedup_key,\n       concat('Retry ', record.job::String) AS text,\n       map('reason', record.reason::String) AS metadata\nFROM scoutlog\nWHERE record.state::String = 'failed'",
    to: "webhook:7f3a1c22-9b40-4d2e-9a1e-0f5c3b8e6d11",
    cooldown: "1h",
  },
];

const KEYS = [
  ["⌘K", "Search windows, tables and docs"],
  ["⌥T", "Open a tab"],
  ["⌥\\", "Put two side by side"],
  ["⌥1–9", "Jump to a tab"],
];

function Shift() {
  return (
    <Frame
      title="Night shift"
      className={styles.shift}
      trail={
        <span className={styles.tally}>
          <b>10</b> jobs, <b>9</b> done, <b data-failed="">1</b> failed
        </span>
      }
    >
      <div className={styles.hours}>{HOURS.map((h) => <span key={h}>{h}</span>)}</div>
      {NIGHT.map(([name, jobs]) => (
        <div key={name} className={styles.row}>
          <span>{name}</span>
          <div>
            {jobs.map(([from, to, label, failed]) => (
              <i key={from} data-failed={failed} style={{ left: `${(from / SHIFT) * 100}%`, width: `${((to - from) / SHIFT) * 100}%` }}>
                {label}
              </i>
            ))}
          </div>
        </div>
      ))}
      <p className={styles.alarm}>
        <time>03:16</time> Atlas couldn’t renew the certificate. <span>Alex was told.</span>
      </p>
    </Frame>
  );
}

export default function PowerUser() {
  return (
    <>
      <SiteNav current="/poweruser" />
      <main id="main" tabIndex={-1}>
        <section className={styles.hero} data-sky="night" aria-labelledby="headline">
          <div className={styles.copy}>
            <Chip size={32} tone="blue" icon={<Moon />} className={styles.tag}>Power users</Chip>
            <h1 id="headline">Your agents work nights.</h1>
            <p>Scout updates packages at midnight. Atlas answers mail at five. Give each one a table to write in, and read the whole night on one screen with your coffee.</p>
            <div className={styles.actions}>
              <ButtonLink size="lg" href={OPEN}>Open Space Station</ButtonLink>
              <ButtonLink size="lg" variant="secondary" href="/docs/cli">Read the CLI guide</ButtonLink>
            </div>
          </div>
          <Shift />
        </section>

        <section className={styles.section} aria-labelledby="keys">
          <div className={styles.duo}>
            <Panel label="Create a table and record a job" title="Terminal">
              {`# Make a table for Scout. The key is shown once.
$ spacestation tables create scoutlog
table-scoutlog-9f3c1a7e…

# Scout writes one line per job.
$ export SPACE_STATION_TABLE_KEY='table-scoutlog-…'
$ spacestation record '{"job":"packages","state":"done","minutes":130}'

# Alex asks how the night went.
$ spacestation query "SELECT record.state::String AS state,
    toInt32(count()) AS jobs FROM scoutlog GROUP BY state"`}
            </Panel>
            <div className={styles.told}>
              <SectionHead id="keys" eyebrow="Set up" title="A key that can only write" />
              <p>Handing an agent your password gives it everything. A table key lets Scout add records to one table. It can’t read them back, open a window or change a setting.</p>
              <p>If a key leaks, replace it with one command. Your windows and records stay as they are.</p>
              <More href="/docs/credentials">What each key can do</More>
            </div>
          </div>
        </section>

        <section className={styles.readers} aria-labelledby="readers">
          <div className={styles.readersHead}>
            <SectionHead
              id="readers"
              centered
              eyebrow="Space Windows"
              title="One window, two readers"
              lede="You look at a picture. An agent in your terminal reads the numbers it was drawn from, so you’re both talking about the same night."
            />
          </div>
          <div className={styles.pair}>
            <div className={styles.eyes}>
              <h3>What you see</h3>
              <Frame title="Night shift" trail={<Chip size={20} tone="green">Live</Chip>}>
                <div className={styles.glance}>
                  <p><b>10</b>jobs</p>
                  <p><b>9</b>done</p>
                  <p data-failed=""><b>1</b>failed</p>
                </div>
                <div className={styles.share}><i /><i /></div>
                <p className={styles.last}><span>certificate</span><span>Atlas</span><span>03:16</span></p>
              </Frame>
            </div>
            <div className={styles.text} data-sky="night">
              <h3>What your agent reads</h3>
              <pre tabIndex={0} role="region" aria-label="The window as JSON">
                <Code>{`$ spacestation windows json win_nights
{
  "json": {
    "night": { "jobs": 10, "done": 9, "failed": 1 },
    "last_failure": {
      "job": "certificate",
      "agent": "Atlas",
      "at": "03:16"
    }
  },
  "metadata": { "is_live": true, … }
}`}</Code>
              </pre>
            </div>
          </div>
          <p className={styles.tools}>
            A window can also offer tools, such as <code>job_detail</code>. A button in the window and a command in the terminal run the same one. <More href="/docs/space-windows">How windows are made</More>
          </p>
        </section>

        <section className={styles.section} aria-labelledby="watch">
          <div className={styles.watch}>
            <div className={styles.told}>
              <SectionHead id="watch" eyebrow="Notifications" title="Leave a question running" />
              <p>You can’t refresh a page in your sleep. Write the question once in SQL and choose who hears the answer. Space Station runs it when a record arrives, or on a schedule in UTC.</p>
              <More href="/docs/notifications">Write a notification</More>
            </div>
            <div className={styles.recipes}>
              {WATCHES.map((w, i) => (
                <details key={w.ask} name="watch" open={i === 0}>
                  <summary>
                    {w.ask} <ChevronDown size={18} aria-hidden="true" />
                  </summary>
                  <p>{w.text}</p>
                  <dl>
                    <dt>When</dt>
                    <dd><code>{w.when}</code></dd>
                    <dt>Ask</dt>
                    <dd tabIndex={0} role="region" aria-label="SQL"><Code>{w.sql}</Code></dd>
                    <dt>Tell</dt>
                    <dd><code>{w.to}</code></dd>
                    <dt>Cooldown</dt>
                    <dd><code>{w.cooldown}</code></dd>
                  </dl>
                </details>
              ))}
            </div>
          </div>
        </section>

        <section className={styles.desk} aria-labelledby="desk">
          <div className={styles.deskInner}>
            <SectionHead id="desk" eyebrow="The workspace" title="Keep the whole crew open" lede="Windows, tables and docs open in tabs, side by side if you like. A window keeps running in its tab while you read another." />
            <dl className={styles.keys}>
              {KEYS.map(([key, what]) => (
                <div key={key}>
                  <dt><kbd>{key}</kbd></dt>
                  <dd>{what}</dd>
                </div>
              ))}
            </dl>
          </div>
        </section>

        <Closing title="Tonight, ask them to leave a note." />
        <Doors
          links={[
            ["Just one thing to watch?", "Start with the simple tour.", "/personal"],
            ["Look after a company’s records", "See who can write, read and change them.", "/enterprise"],
            ["Record from your own code", "A browser, Rust or a terminal.", "/developers"],
          ]}
        />
      </main>
      <SiteFooter note="Alex, Scout, Atlas and their night’s work are examples." />
    </>
  );
}
