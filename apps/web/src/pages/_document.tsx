// The station's document: the colour scheme is chosen before the first paint, and who is signed in is
// asked for before the scripts arrive, at the address this server was given for the backend.
import { Head, Html, Main, NextScript } from "next/document";
import { backendUrl } from "../../lib/endpoints";
import { THEME_SCRIPT } from "../theme-script";

export default function Document() {
  return (
    <Html lang="en" suppressHydrationWarning>
      <Head>
        <script dangerouslySetInnerHTML={{ __html: THEME_SCRIPT }} />
        <link rel="icon" href="/brand/mark.svg" type="image/svg+xml" />
        <script dangerouslySetInnerHTML={{ __html: `window.STATION_BACKEND=${JSON.stringify(backendUrl())}` }} />
        <link rel="preload" as="fetch" href={`${backendUrl()}/api/me`} crossOrigin="use-credentials" />
      </Head>
      <body>
        <Main />
        <NextScript />
      </body>
    </Html>
  );
}
