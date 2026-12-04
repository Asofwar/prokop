import { ValidationResult } from './types';
import { isValidPort, parseHostPort } from './hostPort';

// Mirrors process_shadowsocks() in prokop/files/usr/lib/subscription/parser.uc:
// a link this validator accepts is one the backend can turn into an outbound,
// and the other way round. Two forms are accepted:
//   SIP002: ss://<userinfo>@<host>:<port>[/][?query][#name], where userinfo is
//           base64(url) of method:password or percent-encoded method:password
//   legacy: ss://base64(method:password@host:port)[#name]

const PREFIX = 'ss://';

function invalid(message: string): ValidationResult {
  return { valid: false, message };
}

// base64 or base64url, padding optional, as base64_decode() in the backend.
// Returns null when the value is not base64.
export function decodeShadowsocksBase64(value: string): string | null {
  const normalized = value.replace(/-/g, '+').replace(/_/g, '/');
  if (!normalized || !/^[A-Za-z0-9+/]*={0,2}$/.test(normalized)) {
    return null;
  }

  const unpadded = normalized.replace(/=+$/, '');
  if (unpadded.length % 4 === 1) {
    return null;
  }

  try {
    return atob(unpadded.padEnd(Math.ceil(unpadded.length / 4) * 4, '='));
  } catch {
    return null;
  }
}

// RFC 3986 percent-decoding only: '+' stays '+', it belongs to base64 and to
// passwords.
function percentDecode(value: string): string {
  return value.replace(/%([0-9A-Fa-f]{2})/g, (_match, hex: string) =>
    String.fromCharCode(parseInt(hex, 16)),
  );
}

// method:password, or method:server_key:user_key of a Shadowsocks 2022
// multi-user server: one or two colons, the first one neither leading nor
// trailing.
function isPlainUserinfo(value: string): boolean {
  const first = value.indexOf(':');
  if (first <= 0 || first >= value.length - 1) {
    return false;
  }

  return value.split(':').length <= 3;
}

type SplitLink = { userinfo: string; hostPort: string };

function splitLink(body: string): SplitLink | ValidationResult {
  const at = body.lastIndexOf('@');
  if (at >= 0) {
    return { userinfo: body.slice(0, at), hostPort: body.slice(at + 1) };
  }

  const decoded = decodeShadowsocksBase64(body);
  const decodedAt = decoded ? decoded.lastIndexOf('@') : -1;
  if (!decoded || decodedAt < 0) {
    return invalid(_('Invalid Shadowsocks URL: missing server address'));
  }

  return {
    userinfo: decoded.slice(0, decodedAt),
    hostPort: decoded.slice(decodedAt + 1),
  };
}

function validateCredentials(rawUserinfo: string): ValidationResult | null {
  if (!rawUserinfo) {
    return invalid(_('Invalid Shadowsocks URL: missing credentials'));
  }

  const badCredentials = invalid(
    _(
      'Invalid Shadowsocks URL: credentials must be method:password, both non-empty',
    ),
  );

  let userinfo = percentDecode(rawUserinfo);
  if (!isPlainUserinfo(userinfo)) {
    // ':' is not a base64 character: a plain method:password that is broken
    if (userinfo.includes(':')) {
      return badCredentials;
    }

    const decoded = decodeShadowsocksBase64(userinfo);
    if (decoded === null) {
      return invalid(
        _('Invalid Shadowsocks URL: missing method and password separator ":"'),
      );
    }
    userinfo = decoded;
  }

  const colon = userinfo.indexOf(':');
  if (colon < 0) {
    return invalid(
      _(
        'Invalid Shadowsocks URL: decoded credentials must contain method:password',
      ),
    );
  }

  const method = userinfo.slice(0, colon);
  const password = userinfo.slice(colon + 1);
  if (!method || method === 'ss' || !password) {
    return badCredentials;
  }

  return null;
}

function validateServer(rawHostPort: string): ValidationResult | null {
  // SIP002 puts a '/' between the port and the query: host:port/?plugin=...
  const hostPort = rawHostPort.endsWith('/')
    ? rawHostPort.slice(0, -1)
    : rawHostPort;

  if (!hostPort) {
    return invalid(_('Invalid Shadowsocks URL: missing server address'));
  }

  const parsed = parseHostPort(hostPort);
  if (!parsed) {
    return invalid(_('Invalid Shadowsocks URL: invalid server and port'));
  }

  if (!parsed.host) {
    return invalid(_('Invalid Shadowsocks URL: missing server'));
  }

  if (!parsed.port) {
    return invalid(_('Invalid Shadowsocks URL: missing port'));
  }

  if (!isValidPort(parsed.port)) {
    return invalid(_('Invalid port number. Must be between 1 and 65535'));
  }

  return null;
}

export function validateShadowsocksUrl(url: string): ValidationResult {
  if (!url.startsWith(PREFIX)) {
    return invalid(_('Invalid Shadowsocks URL: must start with ss://'));
  }

  if (/\s/.test(url)) {
    return invalid(_('Invalid Shadowsocks URL: must not contain spaces'));
  }

  // The name after '#' and the query after '?' are free text for the backend.
  const body = url.slice(PREFIX.length).split('#')[0].split('?')[0];
  if (!body) {
    return invalid(_('Invalid Shadowsocks URL: missing credentials'));
  }

  const split = splitLink(body);
  if ('valid' in split) {
    return split;
  }

  return (
    validateCredentials(split.userinfo) ??
    validateServer(split.hostPort) ?? { valid: true, message: _('Valid') }
  );
}
