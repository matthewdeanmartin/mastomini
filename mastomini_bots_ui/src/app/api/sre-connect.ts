/** Public OAuth client: S256 PKCE, one tab, one attempt, ten minute expiry. */
const PENDING = 'mastobots.sre.pkce';
const SCOPE = 'admin:read';
interface Pending {
  instance: string; redirect: string; client: string; verifier: string;
  state: string; started: number; sessionHash: string;
}

function base64url(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}
export async function challenge(verifier: string): Promise<string> {
  return base64url(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier))));
}
export function serverOrigin(value: string): string {
  const url = new URL(value);
  if (url.protocol !== 'https:' || url.username || url.password || url.search || url.hash || url.pathname !== '/') {
    throw new Error('Use the HTTPS address of your Mastomini server, without a path.');
  }
  return url.origin;
}
async function json(url: string, init: RequestInit): Promise<Record<string, unknown>> {
  const response = await fetch(url, { ...init, credentials: 'omit', redirect: 'error', referrerPolicy: 'no-referrer' });
  if (!response.ok) throw new Error(`Mastomini refused the connection (${response.status}). Sign in there as an administrator and try again.`);
  return response.json();
}
export async function beginConnection(instance: string, boardSession: string): Promise<string> {
  if (location.protocol !== 'https:' || !boardSession) throw new Error('Sign in to the bots board over HTTPS first.');
  instance = serverOrigin(instance);
  const redirect = new URL('/app/', location.origin).href;
  sessionStorage.removeItem(PENDING);
  // Fail before registering an app if this browser cannot preserve the proof.
  sessionStorage.setItem(PENDING, '');
  const cache = `mastobots.sre.client:${instance}:${redirect}`;
  let client = sessionStorage.getItem(cache);
  if (!client) {
    const app = await json(`${instance}/api/v1/apps`, {
      method: 'POST', body: new URLSearchParams({ client_name: 'Mastomini bots: admin counts', redirect_uris: redirect, scopes: SCOPE }),
    });
    if (typeof app['client_id'] !== 'string' || !app['client_id']) throw new Error('Mastomini returned no OAuth client ID.');
    client = app['client_id'];
    sessionStorage.setItem(cache, client);
    // client_secret is intentionally discarded: this is a public PKCE client.
  }
  const verifier = base64url(crypto.getRandomValues(new Uint8Array(32)));
  const state = base64url(crypto.getRandomValues(new Uint8Array(32)));
  const pending: Pending = { instance, redirect, client, verifier, state, started: Date.now(), sessionHash: await challenge(boardSession) };
  sessionStorage.setItem(PENDING, JSON.stringify(pending));
  const params = new URLSearchParams({ response_type: 'code', client_id: client, redirect_uri: redirect,
    scope: SCOPE, state, code_challenge: await challenge(verifier), code_challenge_method: 'S256' });
  return `${instance}/oauth/authorize?${params}`;
}

export async function finishConnection(params: URLSearchParams, instance: string, boardSession: string): Promise<string> {
  const raw = sessionStorage.getItem(PENDING);
  sessionStorage.removeItem(PENDING); // consume even on cancellation or invalid state
  if (!raw) throw new Error('This connection attempt is missing or already used. Start again from SRE Setup.');
  const p: Pending = JSON.parse(raw);
  if (!boardSession || p.state !== params.get('state') || Date.now() - p.started > 600_000 || Date.now() < p.started
      || p.instance !== serverOrigin(instance) || p.redirect !== new URL('/app/', location.origin).href
      || p.sessionHash !== await challenge(boardSession)) {
    throw new Error('The connection expired or belongs to a different session or server. Start again from SRE Setup.');
  }
  if (params.has('error')) throw new Error('Mastomini access was not approved. Your saved connection has not changed.');
  const code = params.get('code');
  if (!code) throw new Error('Mastomini returned no authorization code.');
  const token = await json(`${p.instance}/oauth/token`, { method: 'POST', body: new URLSearchParams({
    grant_type: 'authorization_code', client_id: p.client, redirect_uri: p.redirect, code, code_verifier: p.verifier,
  }) });
  if (typeof token['access_token'] !== 'string' || !token['access_token'] || token['scope'] !== SCOPE) {
    throw new Error('Mastomini did not grant exactly read-only admin access.');
  }
  // A regular member can consent to a scope but cannot read admin counts.
  const digest = await json(`${p.instance}/api/mastomini/v1/admin/digest`, {
    headers: { Authorization: `Bearer ${token['access_token']}` },
  });
  if (digest['schema'] !== 'mastomini.admin-digest/1') throw new Error('This server does not support admin counts.');
  return token['access_token'];
}
