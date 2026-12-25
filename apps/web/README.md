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
| `SS_BACKEND_URL` | The backend that `/api` leads to: `http://localhost:8080` in development, the production backend in a build |
| `NEXT_PUBLIC_WS_URL` | Address of the live socket, if it is not the usual one |
| `NEXT_DIST_DIR` | Gives a second server or build in this folder its own output |

The backend address is in `next.config.ts`, the socket's in `lib/api.ts`, and links for people in `src/site/pages.ts`.
A build keeps the addresses it was built with: set `SS_BACKEND_URL` for `npm run build`, not only for `npm run start`.

## Deployment

A merge to `main` puts the site live through Vercel.
The Vercel project's root directory must be `apps/web`, with the Next.js framework; `vercel.json` supplies the build settings.

`next.config.ts` proxies `/api/*` to the backend and sets the response headers. Cookies are HttpOnly and Secure
in production. `SS_COOKIE_DOMAIN=spacestation.teamofsilicons.com` on the backend shares
the application session with the direct WebSocket host and permits CLI login to return
through the frontend. Login-state cookies remain restricted to `/api/auth`. WebSockets use `NEXT_PUBLIC_WS_URL` when supplied, otherwise the production backend
(or `ws://localhost:8080/api/ws` locally).

## How it is served

Every page is a static file on the CDN. `src/app/(site)` is the public site. The signed-in app, the station, is one
page, `src/pages/station.tsx`; `next.config.ts` serves it at `/open`, at `/a/…`, and at `/` for whoever carries the
session cookie. It is a Pages Router page because that router ships less JavaScript and leaves the address to us. It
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
`localStorage`, and the session in a cookie that scripts cannot read.

## Things that surprise people

- `/` is two pages: the public site for strangers, the station for whoever has a session cookie. `next.config.ts` decides.
- `public/mission-control.js` is a copy that the build renews, and it is committed because a Vercel build may not see
  `packages/`. Commit it when the runtime changes.
- `public/downloads` and `public/install.sh` are made by a release (`scripts/package-cli-release.py`). Do not edit them.
- A new page of the public site needs its own route under `src/app/(site)`; a new page of the station does not, it is a tab.
