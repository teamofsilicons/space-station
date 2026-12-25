/** Groups of automatic events. Each is on unless set to `false`. */
export type Captures = {
  /** `session_start`, `session_end` */ session?: boolean;
  /** `page_view`, `page_leave`, `page_return`, `window_focus` */ pages?: boolean;
  /** `click`, `rage_click`, `dead_click`, `outbound_link`, `download` */ clicks?: boolean;
  /** `form_start`, `form_submit`, `form_abandon`, `field_change` */ forms?: boolean;
  /** `copy`, `cut`, `paste`, `print`, `fullscreen` */ clipboard?: boolean;
  /** `media_play`, `media_pause`, `media_progress`, `media_end`, `media_error` */ media?: boolean;
  /** `error`, `resource_error`, `page_crash` */ errors?: boolean;
  /** `console_error` */ console?: boolean;
  /** `csp_violation`, `browser_report` */ reports?: boolean;
  /** `web_vitals` */ vitals?: boolean;
  /** `page_load`, `long_frame` */ performance?: boolean;
  /** `request`, `socket` */ network?: boolean;
  /** `online`, `offline` */ connection?: boolean;
};

export type Problem = {
  /** `storage_full`, `refused`, `size_exceeded`, `unauthorized`, `invalid`, `internal` or `unavailable` */
  code: string;
  reason: string;
  /** How many events it concerns. */
  count?: number;
};

export type SpaceStationWebOptions = {
  /** The route that runs `collect()`. Default `/api/space-station`. */
  endpoint?: string;
  /** Your application, sent with every event. A string is its name. */
  app?: string | { name?: string; version?: string; env?: string; commit?: string; [key: string]: unknown };
  /** The names your route knows the two tables by. `false` turns one off. Default `analytics` for automatic events and `events` for `track`. */
  analyticsTable?: string | false;
  eventsTable?: string | false;
  /** `false` records nothing, or name the groups to turn off: `{ console: false }`. */
  capture?: false | Captures;
  /** `false` waits for `setEnabled(true)`. Default `true`. */
  enabled?: boolean;
  /** Global Privacy Control and Do Not Track leave only `track`, without ids. Default `true`. */
  respectPrivacySignals?: boolean;
  /** The share of sessions whose automatic events are recorded, 0 to 1. `track` is never sampled. Default 1. */
  sampleRate?: number;
  /** Query parameters to keep in page URLs, besides `utm_*`. */
  allowQuery?: string[];
  /** Treat `#/path` as part of the page's address. Default `false`. */
  hashRoutes?: boolean;
  /** How long events wait for company before they are sent, in milliseconds. Default 5000. */
  flushMs?: number;
  /** How much may wait on the device. Default 20 000 events and 20 MB. */
  maxEvents?: number;
  maxBytes?: number;
  /** Sees every event before it is stored. Return it, changed or not, or `null` to drop it. */
  beforeSend?: (record: { event: string; data?: any }) => { event: string; data?: any } | null | undefined;
  /** Hears about lost or refused events and internal faults. */
  onError?: (problem: Problem) => void;
  fetch?: typeof globalThis.fetch;
};

export type SpaceStationWeb = {
  /** Records something that happened in your application. */
  track(name: string, data?: unknown): void;
  /** Records an error you caught, with the events that led up to it. */
  captureError(error: unknown, data?: unknown): void;
  /** Records a page view by hand, for views without a URL of their own. */
  page(name?: string, data?: Record<string, unknown>): void;
  /** Says who is using the page, until `reset`. */
  identify(id: string | number, traits?: Record<string, unknown>): void;
  /** Forgets the user and starts a new anonymous one. Call it on sign-out. */
  reset(): void;
  /** Adds fields to the context of every later event on this page, under `metadata.custom`. `null` removes one. */
  setContext(values: Record<string, unknown>): void;
  /** Remembers a refusal on this device, in every tab, and erases everything stored, unsent events included. */
  optOut(): Promise<void>;
  optIn(): void;
  isEnabled(): boolean;
  /** Pauses or resumes on this page. Deletes nothing. */
  setEnabled(enabled: boolean): boolean;
  /** Sends everything now. Never rejects. `queued` events are still on the device. */
  flush(): Promise<{ sent: number; queued: number }>;
  /** Removes every hook and sends what it can. */
  destroy(): Promise<void>;
};

/** Starts recording. One client per page: a second call returns the first. On a server it does nothing. */
export function createSpaceStationWeb(options?: SpaceStationWebOptions): SpaceStationWeb;
export default createSpaceStationWeb;
