import { ValidationResult } from './types';
import { validateShadowsocksUrl } from './validateShadowsocksUrl';
import { validateVlessUrl } from './validateVlessUrl';
import { validateVmessUrl } from './validateVmessUrl';
import { validateTrojanUrl } from './validateTrojanUrl';
import { validateSocksUrl } from './validateSocksUrl';
import { validateHysteria2Url } from './validateHysteriaUrl';
import { validateTuicAnytlsUrl } from './validateTuicAnytlsUrl';

type ProxyUrlValidator = (url: string) => ValidationResult;

// Each scheme a proxy section takes, and the validator of its links. The
// order is the order of the hint shown for an unknown scheme.
export const PROXY_URL_VALIDATORS: ReadonlyArray<
  readonly [scheme: string, validate: ProxyUrlValidator]
> = [
  ['vless://', validateVlessUrl],
  ['vmess://', validateVmessUrl],
  ['ss://', validateShadowsocksUrl],
  ['trojan://', validateTrojanUrl],
  ['socks4://', validateSocksUrl],
  ['socks4a://', validateSocksUrl],
  ['socks5://', validateSocksUrl],
  ['hysteria2://', validateHysteria2Url],
  ['hy2://', validateHysteria2Url],
  ['tuic://', validateTuicAnytlsUrl],
  ['anytls://', validateTuicAnytlsUrl],
];

export function validateProxyUrl(url: string): ValidationResult {
  const trimmedUrl = url.trim();

  const match = PROXY_URL_VALIDATORS.find(([scheme]) =>
    trimmedUrl.startsWith(scheme),
  );
  if (match) {
    return match[1](trimmedUrl);
  }

  return {
    valid: false,
    message: _(
      'URL must start with vless://, vmess://, ss://, trojan://, socks4://, socks4a://, socks5://, hysteria2://, hy2://, tuic:// or anytls://',
    ),
  };
}
