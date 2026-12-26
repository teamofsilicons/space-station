// The one place that says where Space Station is, and the variable that changes it.

const BACKEND = 'https://backend.spacestation.teamofsilicons.com';
const NAME = 'SILICON_SPACESTATION_BACKEND_URL';
const LOCAL = /^(localhost|127\.0\.0\.1|\[::1\]|.+\.localhost)$/;

/** The address without its trailing slash. Table keys are sent there, so it is https or this machine. */
export function backendUrl(given, env = globalThis.process?.env ?? {}) {
  // Earlier versions read SPACE_STATION_URL. Whoever still sets it must not be sent elsewhere unawares.
  if (!given && !env[NAME] && env.SPACE_STATION_URL) throw new Error(`SPACE_STATION_URL is now called ${NAME}; set that instead`);
  const url = String(given || env[NAME] || BACKEND).replace(/\/+$/, '');
  const { protocol, hostname } = new URL(url);
  if (protocol !== 'https:' && !(protocol === 'http:' && LOCAL.test(hostname))) throw new Error(`${url} is not an address like https://example.com or http://localhost:8080`);
  return url;
}
