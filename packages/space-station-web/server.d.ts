export type CollectOptions = {
  /** Space Station's address, `https` or this machine. Default `$SILICON_SPACESTATION_BACKEND_URL`, else the hosted one. */
  url?: string;
  /** Table keys by the names the browser uses. They never leave the server. */
  tables: Record<string, string | undefined>;
  /** Other origins that may post here, such as `https://www.example.com`. This site always may. */
  origins?: string[];
  /** Default `truncated`: a /24 for IPv4, a /48 for IPv6. */
  ip?: 'truncated' | 'full' | false;
  /** Read the location headers of Vercel, Cloudflare, CloudFront and Netlify. Default `true`. */
  geo?: boolean;
  /** Fields of your own for the context of every event in the request. */
  enrich?: (request: Request) => Record<string, unknown> | undefined | Promise<Record<string, unknown> | undefined>;
  /** The largest body accepted, after decompression. Default 2 MiB. */
  maxBytes?: number;
  /** How long to wait for Space Station. Default 10 000. */
  timeoutMs?: number;
  /** At most one call in ten seconds. Default: `console.error`. */
  onError?: (error: Error) => void;
  fetch?: typeof globalThis.fetch;
};

/** The route the browser package posts to, as a Web-standard handler. Make one and keep it: batches
 *  that arrive while a request to Space Station is under way go together in the next one. */
export function collect(options: CollectOptions): (request: Request) => Promise<Response>;

/** The same route for Node's `(req, res)`. */
export function toNodeHandler(collector: (request: Request) => Promise<Response>): (req: any, res: any) => Promise<void>;

/** For a proxy of your own: turns a posted batch into the body of `POST /api/ingest`. Throws when it is not one. */
export function toIngestBatch(posted: unknown, tables: Record<string, string | undefined>, added?: Record<string, unknown>, now?: number): {
  batch: { batch_id: string; sent_ts_ms: number; resend?: true; contexts: Record<string, unknown>[]; records: { key: string; metadata: Record<string, unknown>; record: Record<string, unknown> }[] };
  /** Records whose table has no key here. */
  unknown: { table: string; metadata: Record<string, unknown>; record: Record<string, unknown> }[];
};
