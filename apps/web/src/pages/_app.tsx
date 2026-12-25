// The station's frame: Silicon UI's styles, then the station's, and the shared typeface.
import type { AppProps } from "next/app";
import Head from "next/head";
import "@teamofsilicons/silicon-ui/styles.css";
import { allo } from "../fonts";
import "../style.css";

export default function App({ Component, pageProps }: AppProps) {
  return (
    <>
      <Head>
        <title>Space Station</title>
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <meta name="robots" content="noindex" />
        {/* On the root, so that what is drawn outside the page (menus, dialogs) has it too. */}
        <style>{`:root{--font-allo:${allo.style.fontFamily}}`}</style>
      </Head>
      <Component {...pageProps} />
    </>
  );
}
