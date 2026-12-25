// The build for a <script> tag. `data-*` attributes are the options, as JSON where they are not
// text; the client is `window.spaceStation`. Calls made before the script arrived are replayed
// when the page collected them in an array: `spaceStation = [['track', 'name', {}]]`.

import { createSpaceStationWeb } from './index.js';

const read = (value) => { try { return JSON.parse(value); } catch { return value; } };
const options = Object.entries(document.currentScript?.dataset ?? {}).map(([name, value]) => [name, read(value)]);
const early = window.spaceStation;
window.spaceStation = createSpaceStationWeb(Object.fromEntries(options));
if (Array.isArray(early)) for (const [method, ...args] of early) window.spaceStation[method]?.(...args);
