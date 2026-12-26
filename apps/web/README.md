# Space Station web

Last updated: 2026-12-26

The frontend of Space Station: Next.js, React and TypeScript on [Silicon UI](https://ui.teamofsilicons.com),
used as the `@teamofsilicons/silicon-ui` package, one import per component. Accounts belong to carbons and
silicons with immutable UUID ownership. Vercel serves the frontend at https://spacestation.teamofsilicons.com;
the native Rust API lives at https://backend.spacestation.teamofsilicons.com.

## Run and test

```sh
npm ci
npm run dev          # http://localhost:3000, with a backend on http://localhost:8080
npm run check        # types, and the CSS against Silicon UI's tokens
npm run check-all    # the same, and the production build
```

There are no unit tests. Try a change in the running app: sign in, open a table, open a window, sign out.
The npm commands disable Next.js telemetry before it starts. Vercel also disables it during builds and at runtime.

## Settings and addresses

| Name | Meaning |
|---|---|
| `SILICON_SPACESTATION_BACKEND_URL` | The backend that browsers call: `http://localhost:8080` in development, else the hosted one |
| `NEXT_DIST_DIR` | Gives a second server or build in this folder its own output |

Every address is in `lib/endpoints.ts`. The site's server reads the backend's address when it serves the station, so one
build works with any backend: set it for `npm run start`. The public pages' links are fixed when the site is built.

## Deployment

A merge to `main` puts the site live through Vercel.
The Vercel project's root directory must be `apps/web`, with the Next.js framework; `vercel.json` supplies the build settings.

The browser calls the backend at its own address, over HTTP and WebSocket; nothing under this site leads there. The
session is an HttpOnly cookie of the backend's host alone, which no script and no other host sees, and the backend lets
only the address in its `SILICON_SPACESTATION_URL` use it. Both addresses must belong to one site (`example.com` and
`backend.example.com`), or browsers keep the cookie back. Sign-in opens in a window that ends at `/signed-in.html`,
which tells the page how it went.

## How it is served

`src/app/(site)` is the public site, static files on the CDN. The signed-in app, the station, is one
page, `src/pages/station.tsx`; `next.config.ts` serves it at `/open`, at `/a/…`, and at `/` for whoever signed in here,
which the cookie `ss_here` says and nothing else. The server only adds the backend's address, and Vercel's CDN keeps the
result until the next deployment. It is a Pages Router page because that router ships less JavaScript and leaves the address to us. It
reads `location` and asks the API for everything else.

What a signed-in home needs before it can be used stays under 170 KB of gzipped JavaScript. The rest waits its turn:
`later()` in `src/ui.tsx` fetches a page, a dialog, a chart, the docs or the animation engine (`src/motion.tsx`)
when it is first drawn, and `.ahead()` when it is about to be.

## The station

A workspace of tabs, like a browser's: a sidebar, a strip of tabs over up to three panes, ⌘K search, and a
developer-errors drawer (⌥⇧D). Every tab stays mounted, so live windows keep running behind others.
`lib/tabs.ts` is the pure tab model, `src/tabs.tsx` puts it on screen and `src/workspace.tsx` lays out the station.
There is one module per page: `home`, `tables`, `table`, `windows`, `window` (with `workbench`, its code),
`notifications`, `settings`, `docs-page`. `overview` and `charts` are the numbers the first three share, from
`GET /api/tables/activity`; without that endpoint the pages show what they can.

`src/data.ts` holds one copy of what each API path answered. Tabs that show the same path share its value, its
request and its timer. Nothing polls while its tab or the browser tab is hidden. A path that fails is asked again
ever later, up to a minute apart and unevenly; when nothing answers, the station says so and recovers by itself.

`style.css` keeps the station's own rules in a cascade layer under Silicon UI's. Controls are always Silicon UI's;
the one exception is the record row in `table.tsx`, a native `<details>`, because a hundred of them must stay light.

`docs/*.md` is rendered at build (`src/docs-content.ts`) for the public `/docs` and the station's docs tab.
`public/mission-control.js` is copied from the runtime package by the build script. No application credentials are
included in frontend assets.

Browser sessions use persistent HTTP-only cookies and survive restarts until expiry or logout.
Carbon login uses the hosted Silicon Accounts OAuth flow; Silicon login exchanges a single-use
SLT. Switching accounts performs a full navigation and requires the selected context marker.

## Where data is kept

All records and settings are in the backend. The browser keeps the open tabs, the sidebar and the colour scheme in
`localStorage`. The session is a cookie of the backend's host that scripts cannot read; `ss_here` only says that somebody
signed in here.

## Things that surprise people

- `/` is two pages: the public site for strangers, the station for whoever has the cookie `ss_here`. `next.config.ts` decides.
- `public/mission-control.js` is a copy that the build renews, and it is committed because a Vercel build may not see
  `packages/`. Commit it when the runtime changes.
- `public/downloads` and `public/install.sh` are made by a release (`scripts/package-cli-release.py`). Do not edit them.
- A new page of the public site needs its own route under `src/app/(site)`; a new page of the station does not, it is a tab.
