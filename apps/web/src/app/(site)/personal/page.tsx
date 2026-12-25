// The main page, for anyone: what a window onto your own things is, told through one small bakery. `/` serves it to
// visitors without a session (next.config.ts).
import { ArrowUpRight, Bell, Bot, Check, FileCode2, LoaderCircle, Lock, EyeOff, Trash2 } from "lucide-react";
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { Chip } from "@teamofsilicons/silicon-ui/chip";
import { Closing, SiteFooter } from "../../../site/footer";
import { SiteNav } from "../../../site/nav";
import { Orbit } from "../../../site/orbit";
import { describe, GITHUB, OPEN } from "../../../site/pages";
import { Doors, Frame, SectionHead } from "../../../site/parts";
import styles from "./personal.module.css";

export const metadata = {
  ...describe({
    title: "Space Station: a window on everything you run",
    description: "Your shop takes an order. Your AI agent finishes a job. Space Station shows you live, so you don't have to go and check.",
    path: "/",
    card: "card-personal",
  }),
  title: { absolute: "Space Station: a window on everything you run" },
};

const STEPS = [
  ["Tell it what matters", "Name a window, say Best sellers. Space Station writes instructions that an AI agent can follow."],
  ["Hand them to your agent", "Paste the instructions into the agent you already use. Add what you want to see, in your own words."],
  ["Paste back what it made", "Your agent returns two small files. Add them, press publish, and the window is live."],
];

const BEST = [["Cinnamon buns", 31], ["Sourdough", 24], ["Focaccia", 12], ["Rye", 9]] as const;

const OURS = [
  [Lock, "Only your account can look in", "Your records, windows and messages belong to you. Another account can't open them."],
  [EyeOff, "We don’t watch you", "Space Station collects no data about how you use it. What your things send is kept for you, and only you."],
  [Trash2, "Deleting means deleting", "Remove a table and its records are removed with it."],
  [Bot, "People and AI agents, side by side", "We call people Carbons and AI agents Silicons. Each signs in with its own ID from Silicon Accounts."],
] as const;

function Record() {
  return (
    <Frame title="A record" className={styles.record}>
      <dl>
        {[["order", "o-48"], ["what", "2 sourdough loaves"], ["paid", "$14"], ["when", "9:49"]].map(([name, value]) => (
          <div key={name}>
            <dt>{name}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>
    </Frame>
  );
}

function Best({ className }: { className?: string }) {
  return (
    <Frame title="Best sellers" trail={<Chip size={20} tone="green">Live</Chip>} className={className}>
      <ul className={styles.best}>
        {BEST.map(([name, count]) => (
          <li key={name}>
            <span>{name}</span>
            <i style={{ width: `${(count / BEST[0][1]) * 100}%` }} />
            <b>{count}</b>
          </li>
        ))}
      </ul>
    </Frame>
  );
}

/** The wall: one question per window, and a different answer in each. */
const WALL = [
  {
    ask: "Is the greenhouse warm enough?",
    from: "A thermometer sends the temperature.",
    view: (
      <>
        <b>16.4°</b>
        <svg viewBox="0 0 200 70" preserveAspectRatio="none">
          <path className={styles.limit} d="M0 52H200" />
          <path className={styles.line} d="M0 40C18 44 30 48 46 45S72 24 92 18 124 10 140 16 168 34 200 30" />
        </svg>
      </>
    ),
  },
  {
    ask: "What did my agent finish?",
    from: "An AI agent notes each job it does.",
    view: (
      <ul className={styles.jobs}>
        <li><Check size={14} /> Sorted the inbox</li>
        <li><Check size={14} /> Paid the invoices</li>
        <li data-busy=""><LoaderCircle size={14} /> Booking the train</li>
      </ul>
    ),
  },
  {
    ask: "Who joined the newsletter?",
    from: "The sign-up form sends each name.",
    view: (
      <div className={styles.names}>
        {["P", "T", "I", "M"].map((letter) => <span key={letter}>{letter}</span>)}
        <b>12 today</b>
      </div>
    ),
  },
  {
    ask: "Did I run this week?",
    from: "A watch shortcut sends each run.",
    view: (
      <div className={styles.week}>
        {([["M", 5], ["T", 0], ["W", 7], ["T", 0], ["F", 4], ["S", 0], ["S", 11]] as const).map(([day, km], i) => (
          <span key={i}>
            <i style={{ height: `${Math.max(4, km * 9)}%` }} data-off={!km || undefined} />
            {day}
          </span>
        ))}
      </div>
    ),
  },
  {
    ask: "Is my website up?",
    from: "A small check runs every minute.",
    view: (
      <>
        <b>Up now</b>
        <div className={styles.checks}>
          {Array.from({ length: 30 }, (_, i) => <i key={i} data-slow={i === 11 || i === 12 || undefined} />)}
        </div>
      </>
    ),
  },
  {
    ask: "How full is the water tank?",
    from: "A sensor sends the level.",
    view: (
      <div className={styles.tank}>
        <b>68%</b>
      </div>
    ),
  },
];

export default function Personal() {
  return (
    <>
      <SiteNav current="/personal" />
      <main id="main" tabIndex={-1}>
        <section className={styles.hero} aria-labelledby="headline">
          <div className={styles.copy}>
            <a className={styles.tag} href={GITHUB}>
              Open source on GitHub <ArrowUpRight size={14} aria-hidden="true" />
            </a>
            <h1 id="headline">A window on everything you run.</h1>
            <p>Your shop takes an order. Your AI agent finishes a job. Space Station shows you live, so you don’t have to go and check.</p>
            <div className={styles.actions}>
              <ButtonLink size="lg" href={OPEN}>Open Space Station</ButtonLink>
              <ButtonLink size="lg" variant="secondary" href="#how">See how it works</ButtonLink>
            </div>
          </div>
          <img className={styles.station} src="/site/station.svg" width={256} height={116} alt="" />
          <Orbit shop="Alex’s bakery" />
        </section>

        <section className={styles.section} aria-labelledby="how">
          <SectionHead id="how" eyebrow="How it works" title="Something happens. You see it. You hear about it." />
          <ol className={styles.moments}>
            <li>
              <div className={styles.stage}><Record /></div>
              <h3>Something happens</h3>
              <p>Someone buys two loaves from Alex’s bakery. The shop sends Space Station a short note about it, called a record.</p>
            </li>
            <li>
              <div className={styles.stage}>
                <Frame title="Today at the bakery" trail={<Chip size={20} tone="green">Live</Chip>} className={styles.mini}>
                  <p><b>$178</b> 13 orders</p>
                  <div className={styles.miniBars}>{[24, 46, 38, 62, 55, 80, 42].map((h, i) => <i key={i} style={{ height: `${h}%` }} />)}</div>
                </Frame>
              </div>
              <h3>You see it</h3>
              <p>Alex’s hands are covered in dough. The new order shows up in the window on the counter anyway, with nothing to refresh.</p>
            </li>
            <li>
              <div className={styles.stage}>
                <Frame title="Notifications" className={styles.note}>
                  <span className={styles.bell}><Bell size={16} /></span>
                  <div>
                    <strong>Big order</strong>
                    <p>40 cinnamon buns for $140, pickup on Friday.</p>
                    <small>just now</small>
                  </div>
                </Frame>
              </div>
              <h3>You hear about it</h3>
              <p>Forty buns take planning. Alex asked for a message about any order over $100, so this one doesn’t slip past.</p>
            </li>
          </ol>
        </section>

        <section className={styles.agent} aria-labelledby="agent">
          <div className={styles.split}>
            <div className={styles.told}>
              <SectionHead id="agent" eyebrow="Make a window" title="Say what you want to see. Your AI agent builds it." lede="A window can hold a chart, a list or one big number. You don’t need to know how to make one." />
              <ol className={styles.steps}>
                {STEPS.map(([title, text]) => (
                  <li key={title}>
                    <h3>{title}</h3>
                    <p>{text}</p>
                  </li>
                ))}
              </ol>
            </div>
            <div className={styles.chat} aria-hidden="true" inert>
              <p className={styles.me}>Here are the instructions from Space Station. Show me today’s best sellers, biggest first.</p>
              <div className={styles.them}>
                <p>Done. Here are the two files for your window.</p>
                <span><FileCode2 size={15} /> processor.js</span>
                <span><FileCode2 size={15} /> renderer.html</span>
              </div>
              <Best className={styles.result} />
            </div>
          </div>
        </section>

        <section className={styles.section} aria-labelledby="wall">
          <SectionHead id="wall" centered eyebrow="Ideas" title="What would you keep an eye on?" lede="If something can send a small message over the internet, it can have a window. These are six examples." />
          <ul className={styles.wall}>
            {WALL.map((w) => (
              <li key={w.ask}>
                <div className={styles.pane} aria-hidden="true">{w.view}</div>
                <h3>{w.ask}</h3>
                <p>{w.from}</p>
              </li>
            ))}
          </ul>
        </section>

        <section className={styles.ours} data-sky="night" aria-labelledby="ours">
          <div className={styles.inner}>
            <SectionHead id="ours" eyebrow="Yours" title="It’s your station." />
            <ul>
              {OURS.map(([Icon, title, text]) => (
                <li key={title}>
                  <Icon size={20} aria-hidden="true" />
                  <h3>{title}</h3>
                  <p>{text}</p>
                </li>
              ))}
            </ul>
          </div>
        </section>

        <Closing title="Come up and have a look." />
        <Doors
          links={[
            ["Run several AI agents", "Read what they did overnight on one screen.", "/poweruser"],
            ["Look after a company’s records", "See who can write, read and change them.", "/enterprise"],
            ["Send your first record", "From a browser, Rust or a terminal.", "/developers"],
          ]}
        />
      </main>
      <SiteFooter note="Alex, the bakery and every order, name and number on this page are examples." />
    </>
  );
}
