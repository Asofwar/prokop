import { describe, it, expect } from 'vitest';
import {
  validateShadowsocksUrl,
  decodeShadowsocksBase64,
} from '../validateShadowsocksUrl';

const b64 = (value) => Buffer.from(value).toString('base64');
const b64url = (value) => Buffer.from(value).toString('base64url');

// '?>' and '?' encode to '/' and '+' in base64 and to '_' and '-' in base64url.
const SLASHY_PASSWORD = 'pa??>>?ss';

const validUrls = [
  [
    'no-client',
    'ss://MjAyMi1ibGFrZTMtYWVzLTI1Ni1nY206ZG1DbHkvWmgxNVd3OStzK0dGWGlGVElrcHc3Yy9xQ0lTYUJyYWk3V2hoWT0@127.0.0.1:25144?type=tcp#shadowsocks-no-client',
  ],
  [
    'client',
    'ss://MjAyMi1ibGFrZTMtYWVzLTI1Ni1nY206S3FiWXZiNkhwb1RmTUt0N2VGcUZQSmJNNXBXaHlFU0ZKTXY2dEp1Ym1Fdz06dzRNMEx5RU9OTGQ5SWlkSGc0endTbzN2R3h4NS9aQ3hId0FpaWlxck5hcz0@127.0.0.1:26627?type=tcp#shadowsocks-client',
  ],
  [
    'plain-user',
    'ss://2022-blake3-aes-256-gcm:dmCly/Zh15Ww9+s+GFXiFTIkpw7c/qCISaBrai7WhhY=@127.0.0.1:27214?type=tcp#shadowsocks-plain-user',
  ],
  [
    'plain-user-ipv6',
    'ss://2022-blake3-aes-256-gcm:dmCly/Zh15Ww9+s+GFXiFTIkpw7c/qCISaBrai7WhhY=@[2001:db8::1]:27214?type=tcp#shadowsocks-ipv6',
  ],
  [
    'base64 userinfo, no query',
    `ss://${b64('aes-256-gcm:pass')}@example.com:8388`,
  ],
  [
    'base64 userinfo without padding',
    `ss://${b64('aes-256-gcm:pass').replace(/=+$/, '')}@example.com:8388`,
  ],
  [
    'base64 userinfo with "/" and "+"',
    `ss://${b64(`aes-256-gcm:${SLASHY_PASSWORD}`)}@example.com:8388`,
  ],
  [
    'base64url userinfo with "_" and "-"',
    `ss://${b64url(`aes-256-gcm:${SLASHY_PASSWORD}`)}@example.com:8388`,
  ],
  [
    'percent-encoded base64 padding',
    `ss://${b64('aes-256-gcm:pass').replace(/=/g, '%3D')}@example.com:8388`,
  ],
  [
    'percent-encoded plain password',
    'ss://2022-blake3-aes-128-gcm:YctPZ6U7xPPcU%2Bgp3u%2B0tx%3D%3D@example.com:8388',
  ],
  [
    'SIP002 plugin after "/"',
    `ss://${b64('aes-256-gcm:pass')}@example.com:8388/?plugin=obfs-local%3Bobfs%3Dhttp#name`,
  ],
  [
    'plain 2022 multi-user server key and user key',
    'ss://2022-blake3-aes-128-gcm:serverkey:userkey@example.com:8388',
  ],
  ['plain password with "@"', 'ss://aes-256-gcm:p@ss@example.com:8388'],
  [
    'legacy whole-link base64',
    `ss://${b64('aes-256-gcm:pass@example.com:8388')}#legacy`,
  ],
  [
    'legacy whole-link base64 with IPv6',
    `ss://${b64('aes-256-gcm:pass@[2001:db8::1]:8388')}`,
  ],
  [
    'fragment with "@" and "?"',
    `ss://${b64('aes-256-gcm:pass')}@example.com:8388#me@home?x`,
  ],
  ['port 1', 'ss://aes-256-gcm:pass@example.com:1'],
  ['port 65535', 'ss://aes-256-gcm:pass@example.com:65535'],
];

const invalidUrls = [
  ['No prefix', 'uuid@127.0.0.1:443?type=tcp', 'must start with ss://'],
  [
    'Wrong scheme',
    'vless://aes-256-gcm:pass@example.com:443',
    'must start with ss://',
  ],
  ['Prefix only', 'ss://', 'missing credentials'],
  ['Only a name', 'ss://#name', 'missing credentials'],
  ['No host', 'ss://aes-256-gcm:pass@:443?type=tcp', 'invalid server and port'],
  [
    'No port',
    'ss://aes-256-gcm:pass@127.0.0.1?type=tcp',
    'invalid server and port',
  ],
  ['Empty port', 'ss://aes-256-gcm:pass@127.0.0.1:', 'missing port'],
  ['Nothing after "@"', 'ss://aes-256-gcm:pass@', 'missing server address'],
  [
    'Invalid host',
    'ss://aes-256-gcm:pass@bad_host:443?type=tcp',
    'invalid server and port',
  ],
  [
    'Invalid port',
    'ss://aes-256-gcm:pass@127.0.0.1:abc?type=tcp',
    'Invalid port number',
  ],
  ['Port 0', 'ss://aes-256-gcm:pass@127.0.0.1:0', 'Invalid port number'],
  [
    'Port out of range',
    'ss://aes-256-gcm:pass@127.0.0.1:99999?type=tcp',
    'Invalid port number',
  ],
  [
    'Negative port',
    'ss://aes-256-gcm:pass@127.0.0.1:-1',
    'Invalid port number',
  ],
  [
    'Contains space',
    'ss://aes-256-gcm:pass@127.0.0.1:443?type=tcp #extra',
    'must not contain spaces',
  ],
  [
    'Contains tab',
    'ss://aes-256-gcm:pass@127.0.0.1:443\t',
    'must not contain spaces',
  ],
  [
    'Unbracketed IPv6 with port',
    'ss://aes-256-gcm:pass@2001:db8::1:443?type=tcp',
    'invalid server and port',
  ],
  [
    'Credentials neither base64 nor method:password',
    'ss://password@127.0.0.1:443',
    'method:password',
  ],
  [
    'Credentials with a dash only',
    'ss://abc-def@example.com:8388',
    'decoded credentials must contain method:password',
  ],
  [
    'Credentials not base64',
    'ss://not*base64@example.com:8388',
    'separator ":"',
  ],
  ['Empty credentials', 'ss://@example.com:8388', 'missing credentials'],
  ['Empty method', 'ss://:pass@example.com:8388', 'both non-empty'],
  [
    'Empty method in base64',
    `ss://${b64(':pass')}@example.com:8388`,
    'both non-empty',
  ],
  [
    'Empty password in base64',
    `ss://${b64('aes-256-gcm:')}@example.com:8388`,
    'both non-empty',
  ],
  ['Method "ss"', 'ss://ss:pass@example.com:8388', 'both non-empty'],
  [
    'Plain credentials with three colons',
    'ss://method:a:b:c@example.com:8388',
    'both non-empty',
  ],
  [
    'Plain credentials ending with ":"',
    'ss://aes-256-gcm:@example.com:8388',
    'both non-empty',
  ],
  [
    'Base64 without ":"',
    `ss://${b64('aes-256-gcm')}@example.com:8388`,
    'decoded credentials must contain method:password',
  ],
  ['Base64 of length 4n+1', 'ss://YWVzL@example.com:8388', 'separator ":"'],
  [
    'Legacy base64 without "@"',
    `ss://${b64('aes-256-gcm:pass')}`,
    'missing server address',
  ],
  ['Legacy not base64', 'ss://not-base64!', 'missing server address'],
  [
    'Legacy base64 with bad port',
    `ss://${b64('aes-256-gcm:pass@example.com:0')}`,
    'Invalid port number',
  ],
];

describe('validateShadowsocksUrl', () => {
  describe.each(validUrls)('Valid URL: %s', (_desc, url) => {
    it(`returns valid=true for "${url}"`, () => {
      const res = validateShadowsocksUrl(url);
      expect(res).toEqual({ valid: true, message: 'Valid' });
    });
  });

  describe.each(invalidUrls)('Invalid URL: %s', (_desc, url, reason) => {
    it(`returns valid=false for "${url}"`, () => {
      const res = validateShadowsocksUrl(url);
      expect(res.valid).toBe(false);
      expect(res.message).toContain(reason);
    });
  });

  it('checks the credentials before the server', () => {
    const res = validateShadowsocksUrl('ss://:pass@bad_host:0');

    expect(res.message).toContain('both non-empty');
  });

  it('does not throw on any input', () => {
    for (const url of [
      'ss://%',
      'ss://%zz@a:1',
      'ss://@@@',
      'ss://[',
      'ss://[::1]',
    ]) {
      expect(() => validateShadowsocksUrl(url)).not.toThrow();
      expect(validateShadowsocksUrl(url).valid).toBe(false);
    }
  });
});

describe('decodeShadowsocksBase64', () => {
  it.each([
    ['padded base64', b64('method:pass'), 'method:pass'],
    ['unpadded base64', b64('method:pass').replace(/=+$/, ''), 'method:pass'],
    ['base64url', b64url(`m:${SLASHY_PASSWORD}`), `m:${SLASHY_PASSWORD}`],
    ['standard alphabet', b64(`m:${SLASHY_PASSWORD}`), `m:${SLASHY_PASSWORD}`],
  ])('decodes %s', (_desc, input, expected) => {
    expect(decodeShadowsocksBase64(input)).toBe(expected);
  });

  it.each([
    ['empty string', ''],
    ['length 4n+1', 'YWVzL'],
    ['foreign characters', 'aes-256-gcm:pass'],
    ['padding in the middle', 'YW=zLTI1'],
    ['too much padding', 'YQ==='],
  ])('returns null for %s', (_desc, input) => {
    expect(decodeShadowsocksBase64(input)).toBeNull();
  });
});
