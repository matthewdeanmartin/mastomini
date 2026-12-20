/// <reference types="node" />
import { webcrypto } from 'node:crypto';
import { beginConnection, challenge, finishConnection, serverOrigin } from './sre-connect';

describe('SRE PKCE connection', () => {
  let request: ReturnType<typeof vi.fn>;
  beforeEach(() => {
    sessionStorage.clear();
    vi.stubGlobal('crypto', webcrypto);
    vi.stubGlobal('location', { protocol: 'https:', origin: 'https://bots.local' });
    request = vi.fn(); vi.stubGlobal('fetch', request);
  });
  afterEach(() => { vi.unstubAllGlobals(); });
  function answer(value: object, ok = true) { request.mockResolvedValueOnce({ ok, status: ok ? 200 : 403, json: async () => value }); }
  async function start() {
    answer({client_id: 'public-client', client_secret: 'discard-me'});
    return new URL(await beginConnection('https://mastomini.local', 'board-session'));
  }
  it('matches the RFC 7636 S256 test vector', async () => {
    expect(await challenge('dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk')).toBe('E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM');
  });
  it('requests only admin:read and completes without a client secret', async () => {
    const url = await start();
    expect(url.searchParams.get('scope')).toBe('admin:read');
    expect(url.searchParams.get('code_challenge_method')).toBe('S256');
    expect(url.searchParams.get('redirect_uri')).toBe('https://bots.local/app/');
    expect(sessionStorage.getItem('mastobots.sre.pkce')).not.toContain('discard-me');
    expect(sessionStorage.getItem('mastobots.sre.pkce')).not.toContain('board-session');
    answer({access_token: 'read-token', scope: 'admin:read'});
    answer({schema: 'mastomini.admin-digest/1'});
    const params = new URLSearchParams({code: 'code', state: url.searchParams.get('state')!});
    expect(await finishConnection(params, 'https://mastomini.local', 'board-session')).toBe('read-token');
    const body = request.mock.calls[1][1].body as URLSearchParams;
    expect(body.has('client_secret')).toBe(false);
    expect(await challenge(body.get('code_verifier')!)).toBe(url.searchParams.get('code_challenge'));
    expect(request.mock.calls[2][1].headers.Authorization).toBe('Bearer read-token');
    await expect(finishConnection(params, 'https://mastomini.local', 'board-session')).rejects.toThrow('already used');
  });
  it.each(['state', 'server', 'session', 'expired'])('rejects changed %s before token exchange', async kind => {
    const url = await start();
    if (kind === 'expired') {
      const pending = JSON.parse(sessionStorage.getItem('mastobots.sre.pkce')!);
      pending.started -= 600_001;
      sessionStorage.setItem('mastobots.sre.pkce', JSON.stringify(pending));
    }
    await expect(finishConnection(new URLSearchParams({code: 'code', state: kind === 'state' ? 'wrong' : url.searchParams.get('state')!}),
      kind === 'server' ? 'https://other.local' : 'https://mastomini.local', kind === 'session' ? 'other-session' : 'board-session')).rejects.toThrow('different session');
    expect(request).toHaveBeenCalledTimes(1);
  });
  it('handles denial without exchange', async () => {
    const url = await start();
    await expect(finishConnection(new URLSearchParams({error: 'access_denied', state: url.searchParams.get('state')!}),
      'https://mastomini.local', 'board-session')).rejects.toThrow('not approved');
    expect(request).toHaveBeenCalledTimes(1);
  });
  it('rejects excess privileges and non-admin users', async () => {
    let url = await start();
    answer({access_token: 'token', scope: 'admin:read admin:write'});
    await expect(finishConnection(new URLSearchParams({code: 'code', state: url.searchParams.get('state')!}),
      'https://mastomini.local', 'board-session')).rejects.toThrow('exactly read-only');
    sessionStorage.clear(); url = await start();
    answer({access_token: 'token', scope: 'admin:read'}); answer({}, false);
    await expect(finishConnection(new URLSearchParams({code: 'code', state: url.searchParams.get('state')!}),
      'https://mastomini.local', 'board-session')).rejects.toThrow('403');
  });
  it.each(['http://mastomini.local', 'https://user:password@mastomini.local', 'https://mastomini.local/path', 'https://mastomini.local/?x=1'])('rejects unsafe server %s', value => {
    expect(() => serverOrigin(value)).toThrow();
  });
});
