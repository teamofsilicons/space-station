# The browser package

`@teamofsilicons/space-station-web` records what happens in a web page: views, clicks, forms,
errors, requests, speed, and the events you name yourself, each with who, where and on what
device. It has no dependencies, works with any framework or none, and is 15 KB compressed
(brotli; 16 KB gzip).

Every event is written to the device before it is sent, and deleted only when Space Station says
it is stored. An outage, a closed tab or a train tunnel delays data; it does not lose it.

Version 0.2 replaces 0.1, which was retired and did nothing. The setup below is new: the route on
your server, the endpoint and the shape of the records all changed.

## Install

```sh
npm install @teamofsilicons/space-station-web
spacestation tables create analytics
spacestation tables create events
```

**The route.** The browser never sees a table key. It posts to your own site, and one line there
adds the key and passes the batch on. In Next.js, `app/api/space-station/route.ts`:

```ts
import { collect } from '@teamofsilicons/space-station-web/server';

export const POST = collect({
  tables: { analytics: process.env.SS_ANALYTICS_KEY, events: process.env.SS_EVENTS_KEY },
});
```

**The page.** In a module that is part of every page (in Next.js, a `'use client'` component in the
root layout):

```ts
import { createSpaceStationWeb } from '@teamofsilicons/space-station-web';

export const station = createSpaceStationWeb({
  app: { name: 'shop', version: '4.12.0', env: 'production' },
});

station.track('order_paid', { id: 'A-1', amount: 12.5 });
```

Create it at the top of a module, not in an effect. On a server it does nothing, and a second call
returns the first client, so there is nothing to guard. Automatic events go to the table your route
calls `analytics`, `track` to `events`; give both names the same key to use one table.

Without a bundler, copy `dist/space-station.js` to your site. Attributes are the options, and the
client is `window.spaceStation`:

```html
<script src="/space-station.js" data-app="shop" data-capture='{"console":false}'></script>
```

### Other servers

`collect()` returns a Web-standard `(Request) => Promise<Response>`, so it fits wherever those are
spoken. Call it once and keep what it returns:

```ts
const handler = collect({ tables: { events: process.env.SS_EVENTS_KEY } });

app.post('/api/space-station', (c) => handler(c.req.raw));            // Hono
Bun.serve({ routes: { '/api/space-station': { POST: handler } } });   // Bun
app.post('/api/space-station', toNodeHandler(handler));               // Express and plain Node
```

`toNodeHandler` is exported next to `collect`. One handler combines the batches that arrive while
it waits for Space Station: a thousand open browsers send it about 200 batches a second, and it
makes 10 to 40 requests of them. On Cloudflare Workers, where requests may not share an answer, each
batch travels alone.

A server in another language does the same three things: replace each record's `table` by its `key`,
post the body to [`/api/ingest`](/docs/api), and return that answer unchanged. A status of 200
without that answer counts as a failure, and the browser keeps the events.

| option of `collect` | |
|---|---|
| `tables` | table keys by the names the browser uses |
| `url` | Space Station's address; default `$SILICON_SPACESTATION_BACKEND_URL`, else the hosted one |
| `origins` | other origins whose pages may post, such as `https://www.example.com`. Your own site always may |
| `ip` | `'truncated'` (default: `203.0.113.0`, `2001:db8:85a3::`), `'full'` or `false` |
| `geo` | `false` ignores the location headers of Vercel, Cloudflare, CloudFront and Netlify |
| `enrich` | `(request) => object`: fields of your own for the context, such as the signed-in account |
| `maxBytes`, `timeoutMs`, `onError` | 2 MiB; 10 s; `console.error`, at most once in ten seconds |

The route is public, as every analytics endpoint is: a script can post events that look like your
site's. Treat the tables as reports from strangers, and put your host's rate limit in front.

## The client

| | |
|---|---|
| `track(name, data?)` | something that happened in your application |
| `captureError(error, data?)` | an error you caught, with the events that led up to it |
| `identify(id, traits?)` · `reset()` | who is using the page, until they sign out |
| `setContext({plan: 'pro'})` | fields for every later event on this page, under `metadata.custom` |
| `page(name?, data?)` | a view without a URL of its own |
| `flush()` | sends now; resolves with `{sent, queued}` and never rejects |
| `optOut()` · `optIn()` | remembers a refusal in every tab and erases what is stored |
| `setEnabled(bool)` · `isEnabled()` | pauses and resumes on this page |
| `destroy()` | takes every hook out of the page |

None of them throws, and only those that return a promise take time. Options, all optional:

| option | default | |
|---|---|---|
| `app` | | name, or `{name, version, env, commit}`: what you will compare releases by |
| `endpoint` | `/api/space-station` | your route |
| `analyticsTable`, `eventsTable` | `'analytics'`, `'events'` | the names your route knows; `false` turns one off |
| `capture` | everything | `false`, or the groups to turn off: `{clicks: false}` |
| `enabled` | `true` | `false` touches nothing until `setEnabled(true)`: for a consent banner |
| `respectPrivacySignals` | `true` | see [Privacy](#privacy) |
| `sampleRate` | `1` | the share of sessions recorded automatically. `track` is never sampled |
| `allowQuery` | `[]` | query parameters that may stay in page URLs, besides `utm_*` |
| `hashRoutes` | `false` | `#/path` is part of the address |
| `flushMs` | `5000` | how long events wait for company |
| `maxEvents`, `maxBytes` | 20 000, 20 MB | how much may wait on the device |
| `beforeSend` | | `({event, data}) => …`: change a record, or return `null` to drop it |
| `onError` | | hears about refused and lost events |

## What arrives

A record is `{event, data}`. Its `metadata` is the context below, the same for every event of a
moment. Cast paths as [SQL](/docs/sql) says:

```sql
SELECT record.data.message::String AS error, metadata.browser.name::String AS browser,
       sum(record.data.count::Int64) AS times, uniq(metadata.anonymous_id::String) AS people
FROM analytics
WHERE record.event::String = 'error' AND metadata.app.version::String = '4.12.0'
GROUP BY error, browser
ORDER BY people DESC
```

### Events

| group in `capture` | event | `record.data` |
|---|---|---|
| `session` | `session_start` | the whole device: `user_agent`, `languages`, `screen`, `display` (contrast, gamut, HDR), `pointer`, `hover`, `gpu`, `battery`, `storage`, `features`, … |
| | `session_end` | `duration_ms`, `pages`, `landing`, `exit`. Known when the next session begins, so a visitor who never returns has none |
| `pages` | `page_view` | `kind` (`load`, `reload`, `push`, `replace`, `traverse`, `back_forward`, `bfcache`, `prerender`, `resume`, `manual`), `from` |
| | `page_leave` | `reason`, `visible_ms`, `engaged_ms`, `scroll_pct`, `clicks`, `keys`, `worst_interaction_ms`, `long_frames`, `blocked_ms`, `heap_mb`. One each time the page is left or hidden, counted from the previous one: `sum()` them |
| | `page_return`, `window_focus` | `away_ms` |
| `clicks` | `click` | `tag`, `id`, `text`, `role`, `name`, `href`, `testid`, `marks`, `selector`, `x`, `y` |
| | `rage_click`, `dead_click` | the element; quick clicks on one spot; a button after which nothing happened |
| | `outbound_link`, `download` | `href`, `host` or `file`, `text` |
| `forms` | `form_start`, `form_submit`, `form_abandon` | `form`, `fields` (names), `last_field`, `invalid`, `duration_ms` |
| | `field_change` | `form`, `field`, `type` |
| `clipboard` | `copy`, `cut`, `paste`, `print`, `fullscreen` | that it happened, and where |
| `media` | `media_play`, `media_pause`, `media_progress`, `media_end`, `media_error` | `src`, `position_s`, `duration_s`, `percent` (25, 50, 75) |
| `errors` | `error` | `kind` (`uncaught`, `unhandled_rejection`, `handled`), `name`, `message`, `stack`, `cause`, `source`, `line`, `breadcrumbs` (the last 20 events), `count` |
| | `resource_error` | `tag`, `url`, `selector`, `count` |
| | `page_crash` | the tab died and was reloaded: `path`, `visible_since_ms` |
| `console` | `console_error` | `message` (objects appear as `[object]`), `stack`, `count` |
| `reports` | `csp_violation`, `browser_report` | `directive`, `blocked`; deprecations and interventions |
| `vitals` | `web_vitals` | `lcp_ms`, `inp_ms`, `cls`, `fcp_ms`, `ttfb_ms`, with the elements responsible. Once per page load, when it is first hidden |
| `performance` | `page_load` | `dns_ms`, `connect_ms`, `tls_ms`, `request_ms`, `response_ms`, `dom_ready_ms`, `load_ms`, `protocol`, `dom_nodes`, `resources` by type, the five `slowest` |
| | `long_frame` | the page froze for half a second: `duration_ms`, `script`, `function`, `count` |
| `network` | `request` | `method`, `url`, `route`, `status`, `ok`, `error` (`aborted`, `timeout`, `offline`, `network`), `duration_ms`, `ttfb_ms`, `request_bytes`, `response_bytes`, `count` |
| | `socket` | WebSocket and EventSource: `state`, `url`, `code`, `open_ms`, `count` |
| `connection` | `offline`, `online` | `offline_ms` |
| always | `identify` | `id`, `traits` |
| | `events_lost` | `reason`, `count`: see [Reliability](#reliability) |

`route` is a path without its ids: `/orders/8123` is `/orders/:id`. `data-ss-name="buy"`, and any
other `data-ss-*` attribute on an element or around it, arrives as `marks.name` and so on: the most
durable way to name what people click.

Events with a `count` come in bursts. The first goes out at once, the same thing again within the
next seconds becomes one event with a sum, and the windows grow while it goes on. A thousand
identical errors are a handful of rows, and `sum(count)` is still a thousand.

### Context

| `metadata.…` | |
|---|---|
| `source`, `sdk`, `app`, `custom` | `'web'`; this package; what you set |
| `anonymous_id`, `user.id`, `user.traits` | the browser; the person, after `identify` |
| `session.id`, `.number`, `.started_ms`, `.landing`, `.referrer` | shared by the tabs of a site; 30 idle minutes end it |
| `page.id`, `.url`, `.path`, `.route`, `.title`, `.referrer`, `.canonical`, `.name` | one `id` per view |
| `tab_id`, `seq` | a tab, and the number of the event in it, per table. A tab that crashed, or went back to a page the browser had kept, starts a new `tab_id` |
| `campaign.source`, `.medium`, `.name`, `.term`, `.content`, `.gclid`, …, `.first` | the last `utm_*` and click ids seen, and the first |
| `browser.name`, `.version`, `.engine`, `.language`, `.app` | `.app` is the app whose built-in browser it is |
| `os.name`, `.version`, `.arch` · `device.type`, `.vendor`, `.model`, `.cores`, `.memory_gb`, `.touch` | |
| `screen`, `viewport`, `display.color_scheme`, `.reduced_motion`, `.mode` | |
| `net.effective`, `.type`, `.downlink`, `.rtt`, `.save_data`, `.online` | |
| `timezone`, `automation`, `privacy.gpc`, `privacy.dnt`, `sample_rate` | `automation`: a driven browser |

Your route adds what only a server knows: `geo.country`, `.region`, `.city`, `.timezone`, `.lat`,
`.lon`; `net.ip`, `.asn`, `.isp`; `bot` and `bot_name`; `accept_language`; `clock_skew_ms`, when the
visitor's clock is a second or more off (positive is ahead); and `channel`, how the session came to
you: `direct`, `search`, `social`, `ai`, `email`, `paid`, `referral` or `campaign`. Location needs a
host that sends it. Cloudflare's *Add visitor location headers* and CloudFront's origin request
policy are off until you turn them on; Fly sends the address only.

### Three questions to start with

```sql
-- Where people spend their time
SELECT metadata.page.route::String AS page, uniq(metadata.page.id::String) AS views,
       round(sum(record.data.engaged_ms::Float64) / 1000 / views) AS engaged_s
FROM analytics WHERE record.event::String IN ('page_view', 'page_leave')
GROUP BY page ORDER BY views DESC

-- How fast it feels, by country
SELECT metadata.geo.country::String AS country, count() AS loads,
       quantile(0.75)(record.data.lcp_ms::Float64) AS lcp, quantile(0.75)(record.data.inp_ms::Float64) AS inp
FROM analytics WHERE record.event::String = 'web_vitals' GROUP BY country ORDER BY loads DESC

-- Whether anything is missing: the numbers of a tab have no gaps
SELECT metadata.tab_id::String AS tab, max(metadata.seq::Int64) - uniqExact(metadata.seq::Int64) AS missing
FROM analytics GROUP BY tab HAVING missing > 0
```

A tab in the last answer lost events, or still has some on its device.

## Privacy

The package never reads or sends: the value of an input, textarea, select or editable element; keys
pressed or the clipboard (that something was pasted, not what); anything about password and payment
fields; cookies or stored data; request and response bodies and headers; a WebSocket's messages;
query strings and fragments, except `utm_*`, ad click ids and your `allowQuery`. It asks for no
permission and takes no canvas, audio or font fingerprint.

Text on a button or link is sent, up to 80 characters, and so are page titles, error messages,
element ids and the paths of URLs. In all of them, email addresses, card numbers and token-like
strings are replaced by `[email]`, `[card]` and `[token]`. That catches patterns, not names: put
`data-ss-mask` on an element whose text is personal, and `data-ss-ignore` on one that should not be
recorded at all. What you pass to `track`, `identify` and `setContext` is sent as it is.

With Global Privacy Control or Do Not Track on, only `track` events are sent, with no user, session
or device id, and nothing is kept but unsent events. `optOut()` erases everything on the device in
all tabs, unsent events included, and records nothing until `optIn()`.

What needs consent where you are is your decision. `enabled: false` stores and sends nothing until
you say so.

## Reliability

**On the way in.** An event goes to IndexedDB at once, and is sent from there. When a page is hidden
or closes, whatever IndexedDB has not confirmed is written to localStorage in the same instant, and
one last request of up to 60 KB goes out that outlives the page. The next page of your site, in any
tab, finds and sends the rest.

**On the way out.** One tab sends for all of them, compressed, about every five seconds: a slower
server gets fewer and larger batches. Failures wait 2 s, then double up to 5 minutes, at random
within that, and `Retry-After` is obeyed. Coming back online sends within three seconds. An event
leaves the device only when Space Station has answered for it. Every event has an id and every
attempt is noted on the device first, so a repeat, minutes or days later, is recognised and stored
once.

**Refused events.** If a batch is refused, it is halved until the one bad event stands alone, and
the others go through. Refused events are parked, tried again every hour, and given up after a week,
so a wrong key can be corrected without losing what came in between.

What can still be lost:

- events in the last few hundredths of a second before the browser itself is killed, and in the
  last moments before the machine loses power
- everything unsent, when the visitor clears site data, closes a private window, or stays away so
  long that the browser clears it: Safari does after seven days without a visit
- the oldest events when more than 20 000 or 20 MB wait, automatic ones first. An `events_lost`
  event says how many, and `onError` hears of it
- events unsent when somebody never comes back: they are safe on a device you will not see again
- where IndexedDB is blocked, localStorage takes over with 1 MB, and there a long outage with
  several tabs open can store an event twice. Where both are blocked, unsent events end with the page
- all of it, for a visitor whose blocker stops requests to your route

**How it was tested.** Two tabs recorded about 3 000 events a run through dropped answers, 503s, an
unreachable server, reloads, a tab closed while offline, a crashed tab and a browser killed with
`kill -9`. Nothing was stored twice in any run, and nothing was lost but, in one, seven events from
the last 40 ms before the kill. `track()` returns in under 0.02 ms on a laptop, and a thousand
events in one go cost less than 0.2 s of main-thread time in all, with no long task. The package
does not stop pages from entering the back/forward cache. All of this is Chrome: Safari and Firefox
use the same code and its fallbacks, but have not been put through these runs.

## Next

[SQL](/docs/sql) · [Space Windows](/docs/space-windows) · [Notifications](/docs/notifications) ·
[HTTP API](/docs/api) · [Rust package](/docs/rust)
