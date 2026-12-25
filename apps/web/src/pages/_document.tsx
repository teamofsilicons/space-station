// The station's document: the colour scheme is chosen before the first paint, and who is signed in is
// asked for before the scripts arrive.
import { Head, Html, Main, NextScript } from "next/document";
import { THEME_SCRIPT } from "../theme-script";

export default function Document() {
  return (
    <Html lang="en" suppressHydrationWarning>
      <Head>
        <script dangerouslySetInnerHTML={{ __html: THEME_SCRIPT }} />
        <link rel="icon" href="/brand/mark.svg" type="image/svg+xml" />
        <link rel="preload" as="fetch" href="/api/me" crossOrigin="anonymous" />
      </Head>
      <body>
        <Main />
        <NextScript />
      </body>
    </Html>
  );
}
