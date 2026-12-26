# @teamofsilicons/space-station-web

Last updated: 2026-12-26

Records what happens in the browser and stores it on the device until Space Station has it: page
views, clicks, forms, errors, requests, web vitals, and the events you name, each with session,
page, campaign, device, network and location. No dependencies, 15 KB compressed.

```sh
npm install @teamofsilicons/space-station-web
```

One route on your server, which keeps the table keys out of the browser. In Next.js,
`app/api/space-station/route.ts`:

```ts
import { collect } from '@teamofsilicons/space-station-web/server';

export const POST = collect({
  tables: { analytics: process.env.SS_ANALYTICS_KEY, events: process.env.SS_EVENTS_KEY },
});
```

One call in a module that every page loads:

```ts
import { createSpaceStationWeb } from '@teamofsilicons/space-station-web';

export const station = createSpaceStationWeb({ app: { name: 'shop', version: '4.12.0' } });

station.track('order_paid', { id: 'A-1', amount: 12.5 });
station.identify('u-17', { plan: 'pro' });
```

Every other server, all options, the list of events and fields, and example SQL are in the
[documentation](https://spacestation.teamofsilicons.com/docs/web).

## What it never captures

- the value of inputs, textareas, selects and editable elements, or keys typed
- what was copied or pasted
- anything about password and payment fields
- cookies, or the contents of localStorage, sessionStorage and IndexedDB
- request and response bodies and headers, and WebSocket messages
- query strings and fragments, except `utm_*`, ad click ids and the names in `allowQuery`
- the text of anything inside `[data-ss-mask]`, and anything at all inside `[data-ss-ignore]`

What looks like an email address, a card number or a token is masked in all captured text. There are
no permission prompts and no canvas, audio or font fingerprinting. With Global Privacy Control or Do
Not Track on, only your `track` calls are sent, without any id. `optOut()` is remembered and erases
the store.

## What it promises

An event is written to IndexedDB before it is sent, or to localStorage when the page is closing, and
deleted only when Space Station has answered for it. Outages, reloads, closed and crashed tabs delay
events and do not lose or repeat them. What can still be lost is
[listed in the documentation](https://spacestation.teamofsilicons.com/docs/web#reliability).

## Coming from 0.1

0.1.2 did nothing. In 0.2 the package records again once you create a client, so read the options
first. New are the server route, the endpoint (`/api/space-station`) and the shape of the records
(`{event, data}`). `analytics()` is gone; use `track()`. `toIngestBatch` moved to `/server`.

## Development

```sh
npm ci
npm test          # builds dist/ and runs the tests
```

An event is noticed by `src/capture.js` or `src/diagnose.js`, or named by the page through `src/index.js`. `context.js`
says who and where, `store.js` keeps it in IndexedDB, and `send.js` posts it to the site's own route. That route is
`src/server.js`: it adds the table keys and the visitor's place, sends the batch to Space Station, and passes the answer
back. The browser deletes an event only then. `script.js` is the version for a `<script>` tag, and `util.js` decides
which text and addresses may leave the page.

The server address is in `src/endpoints.js`; `SILICON_SPACESTATION_BACKEND_URL` or the `url` option replaces it. The browser
never calls Space Station itself.

Things that surprise people:

- `dist/` is not in Git. `npm test` and `npm pack` build it.
- One tab sends for all tabs of a site.
- Sizes and the time a repeated event is recognised must fit the server's numbers in `crates/shared/src/limits.rs`.
