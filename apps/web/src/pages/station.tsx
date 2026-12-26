// The station: one page behind every signed-in address (next.config.ts sends them here). The browser
// reads its own address and decides what to show.
import type { GetServerSideProps } from "next";

export { Station as default } from "../main";

/** The same for everyone, so Vercel's CDN keeps it for as long as this deployment, and with it these addresses, lives. */
export const getServerSideProps: GetServerSideProps = async ({ res }) => {
  res.setHeader("Cache-Control", "public, max-age=0, must-revalidate");
  res.setHeader("Vercel-CDN-Cache-Control", "max-age=31536000");
  return { props: {} };
};
