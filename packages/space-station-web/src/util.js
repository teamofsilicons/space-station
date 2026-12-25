// Small shared pieces: ids, safe JSON, tab-shared settings, and everything that decides which
// text, URLs and elements may leave the page.

export const PREFIX = 'space-station:';

/** A time-ordered UUID (v7), so that the order of ids is the order of events. */
let tick = 0;
export function uuid(at = Date.now()) {
  const bytes = new Uint8Array(16);
  try { crypto.getRandomValues(bytes); } catch { for (let i = 0; i < 16; i++) bytes[i] = Math.random() * 256; }
  tick = (tick + 1) & 0xfff;
  const hex = [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');
  const time = Math.max(0, Math.floor(at)).toString(16).padStart(12, '0').slice(-12);
  const variant = (8 + (bytes[8] & 3)).toString(16);
  return `${time.slice(0, 8)}-${time.slice(8)}-7${tick.toString(16).padStart(3, '0')}-${variant}${hex.slice(17, 20)}-${hex.slice(20)}`;
}

/** Settings shared by the tabs of one site. A blocked localStorage falls back to this page's memory. */
const memory = new Map();
export const shared = {
  get(name) {
    try { return JSON.parse(localStorage.getItem(PREFIX + name)) ?? undefined; } catch { return memory.get(name); }
  },
  set(name, value) {
    memory.set(name, value);
    try {
      if (value === undefined) localStorage.removeItem(PREFIX + name);
      else localStorage.setItem(PREFIX + name, JSON.stringify(value));
    } catch { /* memory has it */ }
  },
};

const LONG = 32 * 1024;
const plain = (_, value) => {
  if (typeof value === 'bigint') return String(value);
  if (typeof value === 'string' && value.length > LONG) return `${value.slice(0, LONG)}...[${value.length}]`;
  if (value instanceof Error) return { name: value.name, message: value.message, stack: value.stack };
  return value;
};

/** JSON of whatever the host app passes: cycles, BigInts and throwing getters included. */
export function toJson(value) {
  try { return JSON.stringify(value, plain); } catch { /* most likely a cycle */ }
  const seen = new WeakSet();
  try {
    return JSON.stringify(value, (key, item) => {
      if (item && typeof item === 'object') {
        if (seen.has(item)) return '[seen]';
        seen.add(item);
      }
      return plain(key, item);
    });
  } catch { return '{"unserializable":true}'; }
}

// Bounded repeats keep these linear on hostile input.
const EMAIL = /[\w.+-]{1,64}(?:@|%40)[\w-]{1,64}\.[\w.-]{2,64}/g;
const DIGITS = /\b\d(?:[ -]?\d){12,18}\b/g;
const TOKEN = /\beyJ[\w-]{8,}\.[\w.-]+|\b(?:[srp]k|gh[opsu]|xox[a-z])[-_][\w-]{12,}|\bAKIA\w{16}|\b(?=\w*\d)(?=\w*[a-z])\w{32,}\b/gi;

function isCard(digits) {
  let sum = 0;
  [...digits.replace(/\D/g, '')].reverse().forEach((digit, i) => {
    const n = digit * (1 + (i % 2));
    sum += n > 9 ? n - 9 : n;
  });
  return sum % 10 === 0;
}

export const mask = (text) => String(text)
  .replace(EMAIL, '[email]')
  .replace(TOKEN, '[token]')
  .replace(DIGITS, (digits) => (isCard(digits) ? '[card]' : digits));

/** One masked line of at most `max` characters; the margin lets a secret on the edge be recognised. */
export function clip(text, max = 100) {
  if (text === undefined || text === null || text === '') return undefined;
  return mask(String(text).slice(0, max * 4 + 200).replace(/\s+/g, ' ').trim()).slice(0, max) || undefined;
}

/** Origin and path; `keep` says which query parameters survive. Never credentials or a fragment. */
export function cleanUrl(value, keep = () => false) {
  if (!value) return undefined;
  try {
    const url = new URL(value, document.baseURI);
    if (!/^(https?|wss?):$/.test(url.protocol)) return url.protocol; // data:, blob:, mailto: are content
    for (const key of [...new Set(url.searchParams.keys())]) if (!keep(key)) url.searchParams.delete(key);
    return clip(`${url.origin}${url.pathname}${url.search}`, 500);
  } catch { return undefined; }
}

const ID = /^(\d+|(?=.*\d)[\da-f-]{8,}|(?=.*\d)\w{16,})$/i;
/** `/orders/8123` and `/orders/8124` are one route: `/orders/:id`. */
export const routeOf = (path) => clip(path, 300)?.replace(/[^/]+/g, (part) => (ID.test(part) ? ':id' : part));

const FIELD = 'input,textarea,select';
const NO_TEXT = `[data-ss-mask],[data-ss-ignore],${FIELD},option,script,style,[contenteditable]:not([contenteditable=false])`;
export const ACTIONABLE = 'a,button,summary,label,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],[role=switch],[onclick],[data-ss-name]';
const SECRET = /passw|pwd|card|cc-|cvv|cvc|csc|iban|ssn|otp|one-time|secret|token|\bpin\b/i;

/** Like `closest`, and it also climbs out of shadow roots. */
export function within(element, selector) {
  for (let el = element; el?.closest; el = el.getRootNode().host) if (el.closest(selector)) return true;
  return false;
}
export const isField = (el) => !!el?.matches?.(FIELD);

/** Password and payment fields. Once a password field, always one: "show password" changes the type. */
const secrets = new WeakSet();
export function isSecret(el) {
  if (!isField(el)) return false;
  const secret = secrets.has(el) || el.type === 'password'
    || SECRET.test(`${el.name} ${el.id} ${el.getAttribute('autocomplete')}`);
  if (secret) secrets.add(el);
  return secret;
}

function textOf(el) {
  if (el.isContentEditable || within(el, '[data-ss-mask]') || el.matches(NO_TEXT)) return undefined;
  const walker = document.createTreeWalker(el, 5, (node) => (node.nodeType === 1 && node.matches(NO_TEXT) ? 2 : 1));
  let text = '';
  for (let i = 0; i < 200 && text.length < 200 && walker.nextNode(); i++) {
    if (walker.currentNode.nodeType === 3) text += ` ${walker.currentNode.data}`;
  }
  return clip(el.getAttribute('aria-label') || text.trim() || el.getAttribute('alt') || el.title, 80);
}

/** A short path to an element: enough to find it again, without its content. */
export function selectorOf(element) {
  const parts = [];
  for (let el = element; el?.tagName && parts.length < 4; el = el.parentElement) {
    const tag = el.tagName.toLowerCase();
    if (el.id && typeof el.id === 'string') { parts.unshift(`${tag}#${el.id}`); break; }
    const name = el.classList?.[0] ? `.${el.classList[0]}` : '';
    let nth = 1;
    for (let twin = el.previousElementSibling; twin && nth < 100; twin = twin.previousElementSibling) if (twin.tagName === el.tagName) nth += 1;
    parts.unshift(tag + name + (nth > 1 ? `:nth-of-type(${nth})` : ''));
  }
  return clip(parts.join('>'), 200);
}

/** What an event says about an element, or undefined where nothing may be said. */
export function describe(el) {
  if (!el?.matches || within(el, '[data-ss-ignore]') || isSecret(el)) return undefined;
  const get = (name) => clip(el.getAttribute(name), 80);
  const marks = {};
  for (let up = el; up; up = up.parentElement) {
    for (const key in up.dataset) if (/^ss[A-Z]/.test(key) && key !== 'ssMask') marks[key.slice(2).toLowerCase()] ??= clip(up.dataset[key], 80);
  }
  return {
    tag: el.tagName.toLowerCase(),
    id: get('id'),
    name: get('name'),
    type: get('type'),
    role: get('role'),
    testid: get('data-testid'),
    marks: Object.keys(marks).length ? marks : undefined,
    text: el.matches(ACTIONABLE) ? textOf(el) : undefined,
    href: el.href && typeof el.href === 'string' ? cleanUrl(el.href) : undefined,
    selector: selectorOf(el),
  };
}
