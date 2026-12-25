// The ideas shaping the station, and where each came from.
import { Closing, SiteFooter } from "../../../site/footer";
import { SiteNav } from "../../../site/nav";
import { describe } from "../../../site/pages";
import styles from "./inspirations.module.css";

export const metadata = describe({
  title: "Inspirations",
  description: "The ideas shaping Space Station, and the people and products they came from.",
  path: "/inspirations",
});

const IDEAS = [
  ["See the whole orbit", "Heart Aerospace", "A single calm frame can carry a complex system. We borrow the confidence: one strong surface, one next move."],
  ["Explain by unfolding", "Postevand", "Product stories feel clearer when each chapter earns its place. Space Station shows a record’s route the same way: it arrives, it changes a view, it sends a message."],
  ["Make progress legible", "X Business", "A numbered path reduces hesitation. Every table, window and notification should feel like the next instrument on a flight deck."],
  ["Let the grid breathe", "Cosmos", "Small marks become a field. Dither and quiet hover states give the interface depth without noise."],
  ["Use the edge as a cue", "Arc", "The sidebar belongs to the room. The paper belongs to the work. A little separation makes the page feel held."],
  ["Tell the truth plainly", "Making Software", "The best line is often the one that says exactly what happened: records arrived, a view changed, a message went out."],
] as const;

export default function Inspirations() {
  return (
    <>
      <SiteNav />
      <main id="main" tabIndex={-1}>
        <section className={styles.page} aria-labelledby="headline">
          <div className={styles.head}>
            <h1 id="headline">Inspirations for the station</h1>
            <p>Six ideas behind how Space Station looks and speaks, and where each one came from.</p>
          </div>
          <ol className={styles.ideas}>
            {IDEAS.map(([title, source, text]) => (
              <li key={title}>
                <h2>{title}</h2>
                <p>{text}</p>
                <p className={styles.source}>From {source}</p>
              </li>
            ))}
          </ol>
        </section>
        <Closing title="See what they add up to." />
      </main>
      <SiteFooter />
    </>
  );
}
