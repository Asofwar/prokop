import { describe, it, expect } from 'vitest';
import { validateProxyUrl, PROXY_URL_VALIDATORS } from '../validateProxyUrl';

const validUrls = [
  ['shadowsocks', 'ss://YWVzLTI1Ni1nY206cGFzcw@example.com:8388'],
  [
    'vless',
    'vless://94792286-7bbe-4f33-8b36-18d1bbf70723@example.com:443?type=tcp&encryption=none&security=none',
  ],
  [
    'vmess',
    `vmess://${Buffer.from(
      JSON.stringify({
        v: '2',
        ps: 'Example VMess',
        add: 'example.com',
        port: '443',
        id: '94792286-7bbe-4f33-8b36-18d1bbf70723',
        aid: '0',
        scy: 'auto',
        net: 'ws',
        type: 'none',
        host: 'example.com',
        path: '/ws',
        tls: 'tls',
        sni: 'example.com',
      }),
    ).toString('base64')}`,
  ],
  ['trojan', 'trojan://password@example.com:443'],
  ['socks4', 'socks4://127.0.0.1:1080'],
  ['socks4a', 'socks4a://example.com:1080'],
  ['socks5', 'socks5://user:pass@example.com:1080'],
  ['hysteria2', 'hysteria2://password@example.com:443'],
  ['hy2', 'hy2://password@example.com:443'],
  ['tuic', 'tuic://uuid:password@example.com:443'],
  ['anytls', 'anytls://password@example.com:443'],
];

// The scheme and the protocol name its own validator puts in its errors: a
// broken link of each scheme must reach that validator.
const dispatch = [
  ['vless://', 'VLESS'],
  ['vmess://', 'VMess'],
  ['ss://', 'Shadowsocks'],
  ['trojan://', 'Trojan'],
  ['socks4://', 'SOCKS'],
  ['socks4a://', 'SOCKS'],
  ['socks5://', 'SOCKS'],
  ['hysteria2://', 'HY2'],
  ['hy2://', 'HY2'],
  ['tuic://', 'TUIC'],
  ['anytls://', 'AnyTLS'],
];

describe('validateProxyUrl', () => {
  describe.each(validUrls)('Valid proxy URL: %s', (_desc, url) => {
    it(`returns valid=true for "${url}"`, () => {
      const res = validateProxyUrl(url);
      expect(res).toEqual({ valid: true, message: 'Valid' });
    });
  });

  describe.each(dispatch)('Dispatch of %s', (scheme, protocol) => {
    it(`hands a broken ${scheme} link to the ${protocol} validator`, () => {
      const res = validateProxyUrl(`${scheme}broken link`);

      expect(res.valid).toBe(false);
      expect(res.message).toBe(
        `Invalid ${protocol} URL: must not contain spaces`,
      );
    });
  });

  it('covers every scheme in the dispatch table', () => {
    expect(PROXY_URL_VALIDATORS.map(([scheme]) => scheme)).toEqual(
      dispatch.map(([scheme]) => scheme),
    );
  });

  it('trims surrounding whitespace before dispatching', () => {
    const res = validateProxyUrl('  socks5://user:pass@example.com:1080  ');

    expect(res.valid).toBe(true);
  });

  it('trims newlines and tabs pasted with the link', () => {
    const res = validateProxyUrl('\n\ttrojan://password@example.com:443\n');

    expect(res.valid).toBe(true);
  });

  it('returns a clear error for unsupported protocols', () => {
    const res = validateProxyUrl('wireguard://example.com');

    expect(res.valid).toBe(false);
    expect(res.message).toContain('vmess://');
    expect(res.message).toContain('socks4a://');
    expect(res.message).toContain('hy2://');
  });

  it('lists every supported scheme in the unsupported-protocol error', () => {
    const { message } = validateProxyUrl('wireguard://example.com');

    for (const [scheme] of PROXY_URL_VALIDATORS) {
      expect(message).toContain(scheme);
    }
  });

  it.each([
    ['empty string', ''],
    ['whitespace only', '   '],
    ['bare host', 'example.com:443'],
    ['uppercase scheme', 'SS://YWVzLTI1Ni1nY206cGFzcw@example.com:8388'],
    ['socks without version', 'socks://127.0.0.1:1080'],
    ['ssr', 'ssr://ZXhhbXBsZS5jb206ODM4OA'],
    [
      'scheme not at the start',
      'x ss://YWVzLTI1Ni1nY206cGFzcw@example.com:8388',
    ],
  ])('rejects %s as an unsupported protocol', (_desc, url) => {
    const res = validateProxyUrl(url);

    expect(res.valid).toBe(false);
    expect(res.message).toMatch(/^URL must start with /);
  });

  it('rejects native HTTP proxy URLs', () => {
    const res = validateProxyUrl('https://user:pass@example.com:443');

    expect(res.valid).toBe(false);
    expect(res.message).not.toContain('http://');
  });

  it('rejects VMess configs with an invalid server host', () => {
    const config = Buffer.from(
      JSON.stringify({ add: 'bad_host', port: '443', id: 'uuid' }),
    ).toString('base64');

    expect(validateProxyUrl(`vmess://${config}`).valid).toBe(false);
  });
});
