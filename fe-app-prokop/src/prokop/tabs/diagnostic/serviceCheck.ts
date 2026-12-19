import { asText } from '../../../helpers/asText';
import { ProkopShellMethods } from '../../methods';
import { Prokop } from '../../types';
import { renderProvenance } from '../../ui/status';
import type { SiteRow } from './siteCheck';
import type { StatusTone } from './statusLabels';

// "Check a service" (#27): ready targets of a service, each asked on its own
// public path with its own method by the router. The HTTP code is compared
// with the codes that confirm the service (an API without a key answers
// 401, a public image 200), apart from whether TCP and TLS work. The exit
// chain is shown only when sing-box's connections single out this request.

export const SERVICE_PROFILES: { id: string; label: string }[] = [
  { id: 'youtube', label: 'YouTube' },
  { id: 'openai', label: 'OpenAI' },
];

function codes(list: number[]) {
  return list.join(', ');
}

export function connectionText(request: Prokop.ServiceProbeRequest): {
  value: string;
  tone: StatusTone;
} {
  if (request.status === 'not_checked')
    return { value: _('Not checked'), tone: 'neutral' };
  if (request.status === 'unavailable')
    return { value: _('Not available for checking'), tone: 'neutral' };
  if (request.tcp && request.tls)
    return { value: _('TCP and TLS established'), tone: 'success' };
  if (request.tcp && request.failure === 'tls_timeout')
    return { value: _('TCP established, TLS timed out'), tone: 'error' };
  if (request.tcp)
    return { value: _('TCP established, TLS failed'), tone: 'error' };
  if (request.failure === 'tcp_timeout')
    return { value: _('TCP connection timed out'), tone: 'error' };
  if (request.failure === 'connect_failed')
    return { value: _('TCP connection refused'), tone: 'error' };
  return { value: _('No connection'), tone: 'error' };
}

export function httpText(target: Prokop.ServiceProbeTarget): {
  value: string;
  tone: StatusTone;
} {
  const request = target.https;
  const code = Number(request.http || 0);
  if (request.status === 'not_checked' || request.status === 'unavailable')
    return { value: _('Not checked'), tone: 'neutral' };
  if (!code) return { value: _('No answer'), tone: 'error' };
  if (request.match === 'expected')
    return {
      value: _('%s, as expected').replace('%s', String(code)),
      tone: 'success',
    };
  return {
    value: _('%s instead of %s')
      .replace('%s', String(code))
      .replace('%s', codes(target.expect)),
    tone: 'warning',
  };
}

export function quicText(request: Prokop.ServiceProbeRequest): {
  value: string;
  tone: StatusTone;
} {
  if (request.status === 'not_checked')
    return { value: _('Not checked'), tone: 'neutral' };
  if (request.status === 'unavailable')
    return {
      value: _('Not available: curl on the router has no HTTP/3'),
      tone: 'neutral',
    };
  if (request.status === 'ok')
    return {
      value: request.http
        ? _('Works, HTTP %s').replace('%s', request.http)
        : _('Works'),
      tone: 'success',
    };
  return { value: _('Does not work'), tone: 'warning' };
}

export function serviceTargetRows(
  target: Prokop.ServiceProbeTarget,
): SiteRow[] {
  const dns: SiteRow = target.dns.address
    ? {
        label: _('DNS'),
        value:
          target.dns.kind === 'FakeIP'
            ? _('FakeIP %s').replace('%s', target.dns.address)
            : target.dns.address,
        note: '',
        provenance: 'observed',
        tone: 'success',
      }
    : {
        label: _('DNS'),
        value: _('No answer'),
        note: '',
        provenance: 'observed',
        tone: 'error',
      };
  const connection = connectionText(target.https);
  const http = httpText(target);
  const quic = quicText(target.quic);
  const chains = target.https.chains;
  return [
    {
      label: _('Request'),
      value: `${target.method} https://${target.host}${target.path}`,
      note: _('Expected HTTP codes: %s').replace('%s', codes(target.expect)),
      provenance: 'configured',
      tone: 'neutral',
    },
    dns,
    {
      label: _('Connection'),
      ...connection,
      note: '',
      provenance:
        target.https.status === 'not_checked' ? 'unknown' : 'observed',
    },
    {
      label: _('HTTP answer'),
      ...http,
      note: '',
      provenance: http.tone === 'neutral' ? 'unknown' : 'observed',
    },
    {
      label: _('QUIC'),
      ...quic,
      note: '',
      provenance: quic.tone === 'neutral' ? 'unknown' : 'observed',
    },
    chains && chains.length
      ? {
          label: _('Exit chain'),
          value: chains.join(' → '),
          note: '',
          provenance: 'observed',
          tone: 'neutral',
        }
      : {
          label: _('Exit chain'),
          value: _('Not confirmed'),
          note: _(
            'The connections of sing-box did not single out this request. A real address alone does not prove that the request went past the proxy.',
          ),
          provenance: 'unknown',
          tone: 'neutral',
        },
  ];
}

export function serviceTargetVerdict(target: Prokop.ServiceProbeTarget): {
  text: string;
  tone: StatusTone;
} {
  switch (target.verdict) {
    case 'ok':
      return { text: _('Answers as expected'), tone: 'success' };
    case 'unexpected_code':
      return {
        text: _('Reachable, but the service answered %s instead of %s')
          .replace('%s', String(target.https.http || ''))
          .replace('%s', codes(target.expect)),
        tone: 'warning',
      };
    case 'dns_failed':
      return {
        text: _('The name does not resolve on the router'),
        tone: 'error',
      };
    case 'tls_timeout':
      return { text: _('TLS handshake timed out'), tone: 'error' };
    case 'tcp_timeout':
      return { text: _('TCP connection timed out'), tone: 'error' };
    case 'unavailable':
      return { text: _('Not available for checking'), tone: 'neutral' };
    default:
      return { text: _('The service did not answer'), tone: 'error' };
  }
}

function renderRow(row: SiteRow) {
  return [
    E('dt', {}, asText(row.label)),
    E('dd', {}, [
      E('span', { class: 'fkp-site__value' }, [
        E(
          'span',
          row.tone === 'neutral' ? {} : { class: `fkp-diag-text--${row.tone}` },
          asText(row.value),
        ),
        ' ',
        renderProvenance(row.provenance),
      ]),
      row.note ? E('small', {}, asText(row.note)) : '',
    ]),
  ];
}

export function renderServiceResult(result: Prokop.ServiceProbeResult) {
  return result.targets.map((target) => {
    const verdict = serviceTargetVerdict(target);
    return E('div', { class: 'fkp-service__target' }, [
      E('h4', {}, [
        ...asText(`${target.host} `),
        E(
          'span',
          { class: `fkp-diag-text--${verdict.tone}` },
          asText(verdict.text),
        ),
      ]),
      E(
        'dl',
        { class: 'fkp-route__facts' },
        serviceTargetRows(target).flatMap(renderRow),
      ),
    ]);
  });
}

export function initServiceCheck() {
  const button = document.getElementById(
    'service-check-run',
  ) as HTMLButtonElement | null;
  const select = document.getElementById(
    'service-check-profile',
  ) as HTMLSelectElement | null;
  const container = document.getElementById('service-check-result');
  if (!button || !select || !container || button.onclick) return;

  select.onchange = () => container.replaceChildren();
  button.onclick = async () => {
    const profile = select.value;
    container.textContent = _('Checking…');
    button.disabled = true;
    try {
      const response = await ProkopShellMethods.serviceProbe(profile);
      if (select.value !== profile) return;
      if (!response.success || !Array.isArray(response.data?.targets)) {
        container.textContent = _(
          'The service check did not complete. Try again.',
        );
        return;
      }
      container.replaceChildren(...renderServiceResult(response.data));
    } catch (_error) {
      if (select.value === profile)
        container.textContent = _(
          'The service check did not complete. Try again.',
        );
    } finally {
      button.disabled = false;
    }
  };
}
