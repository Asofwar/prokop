import { asText } from '../../../helpers/asText';
import { ProkopShellMethods } from '../../methods';
import { Prokop } from '../../types';
import { formatDateTime } from '../../ui/time';
import { initDeviceSelect, type LoadDevices } from './deviceSelect';
import { renderRow, routeRow, type SiteRow } from './siteCheck';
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

interface DeviceConnection {
  chains?: string[];
  start?: string;
  metadata?: {
    sourceIP?: string;
    host?: string;
    sniffHost?: string;
    network?: string;
    destinationPort?: string | number;
  };
}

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

// The connection of this very device to the name, the latest of those that
// sing-box has open now; it does not keep closed ones.
export function deviceConnection(
  data: unknown,
  device: string,
  host: string,
): DeviceConnection | undefined {
  const list = (data as { connections?: DeviceConnection[] } | undefined)
    ?.connections;
  return (Array.isArray(list) ? list : [])
    .filter(
      ({ metadata, chains }) =>
        metadata?.sourceIP === device &&
        (metadata.sniffHost || metadata.host || '').toLowerCase() === host &&
        chains?.length,
    )
    .sort((a, b) => startedAt(b) - startedAt(a))[0];
}

function startedAt(connection: DeviceConnection) {
  return Date.parse(connection.start || '') || 0;
}

// What the configuration assigns to the device and what the device really
// does. Only these two describe one client, so only they are compared; the
// request of the router is a client of its own.
export function deviceRows(
  trace: Prokop.RouteTrace | undefined,
  connection: DeviceConnection | undefined,
): SiteRow[] {
  const outbound =
    trace?.outbound.provenance === 'simulated'
      ? String(trace.outbound.value || '')
      : '';
  const route: SiteRow = trace
    ? routeRow(trace)
    : {
        label: '',
        value: _('Rule not calculated'),
        note: _('The route check did not complete. Try again.'),
        provenance: 'unknown',
        tone: 'neutral',
      };
  const expected = {
    ...route,
    label: _('Expected route'),
    note: [route.note, outbound && `${_('Outbound')}: ${outbound}`]
      .filter(Boolean)
      .join('. '),
  };
  if (!connection)
    return [
      expected,
      {
        label: _('Device connection'),
        value: _('No open connection now'),
        note: _('Open the service on the device and repeat the check.'),
        provenance: 'unknown',
        tone: 'neutral',
      },
    ];

  const chains = connection.chains || [];
  const { network, destinationPort } = connection.metadata || {};
  // The route is calculated for TCP 443; rules may treat QUIC differently.
  const comparable =
    network?.toLowerCase() === 'tcp' && String(destinationPort) === '443';
  const differs = comparable && outbound && !chains.includes(outbound);
  const opened = startedAt(connection);
  return [
    expected,
    {
      label: _('Device connection'),
      value: chains.join(' → '),
      note: [
        opened && _('Opened: %s').replace('%s', formatDateTime(opened / 1000)),
        !comparable &&
          _('Not TCP 443, so it is not compared with the expected route'),
        differs &&
          _(
            'Differs from the expected route. A connection keeps the route it was opened with: reopen the service on the device and repeat the check',
          ),
      ]
        .filter(Boolean)
        .join('. '),
      provenance: 'observed',
      tone: differs ? 'warning' : 'neutral',
    },
  ];
}

function facts(rows: SiteRow[]) {
  return E('dl', { class: 'fkp-route__facts' }, rows.flatMap(renderRow));
}

export function renderServiceResult(
  result: Prokop.ServiceProbeResult,
  device?: {
    label: string;
    rows: SiteRow[][];
  },
) {
  const targets = result.targets.map((target, index) => {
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
      ...(device
        ? [
            E('h5', {}, asText(device.label)),
            facts(device.rows[index]),
            E('h5', {}, _('Request of the router itself')),
          ]
        : []),
      facts(serviceTargetRows(target)),
    ]);
  });
  const notes = [
    device &&
      _(
        'The router is a separate client: its route may differ from the route of the device, and this is not an error.',
      ),
    result.profile === 'youtube' &&
      _(
        'Only the site, a thumbnail and the API were checked. The speed of video was not measured.',
      ),
  ].filter(Boolean) as string[];
  return [
    ...targets,
    ...notes.map((note) => E('p', { class: 'fkp-diag-hint' }, asText(note))),
  ];
}

export function initServiceCheck(loadDevices?: LoadDevices) {
  const button = document.getElementById(
    'service-check-run',
  ) as HTMLButtonElement | null;
  const select = document.getElementById(
    'service-check-profile',
  ) as HTMLSelectElement | null;
  const deviceSelect = document.getElementById(
    'service-check-device',
  ) as HTMLSelectElement | null;
  const container = document.getElementById('service-check-result');
  if (!button || !select || !container || button.onclick) return;

  const clear = () => container.replaceChildren();
  select.onchange = clear;
  initDeviceSelect(deviceSelect, loadDevices, clear);
  button.onclick = async () => {
    const profile = select.value;
    const device = deviceSelect?.value || '';
    const label = deviceSelect?.selectedOptions?.[0]?.textContent || device;
    const stale = () =>
      select.value !== profile || (deviceSelect?.value || '') !== device;
    container.textContent = _('Checking…');
    button.disabled = true;
    try {
      const response = await ProkopShellMethods.serviceProbe(profile);
      if (stale()) return;
      if (!response.success || !Array.isArray(response.data?.targets)) {
        container.textContent = _(
          'The service check did not complete. Try again.',
        );
        return;
      }
      const result = response.data;
      if (!device) {
        container.replaceChildren(...renderServiceResult(result));
        return;
      }
      const [connections, ...traces] = await Promise.all([
        ProkopShellMethods.getClashApiConnections(),
        ...result.targets.map(({ host }) =>
          ProkopShellMethods.routeTrace(host, device, 'TCP', '443'),
        ),
      ]);
      if (stale()) return;
      const open = connections.success ? connections.data : undefined;
      const rows = result.targets.map(({ host }, index) => {
        const trace = traces[index];
        return deviceRows(
          trace.success && trace.data?.target ? trace.data : undefined,
          deviceConnection(open, device, host),
        );
      });
      container.replaceChildren(
        ...renderServiceResult(result, { label, rows }),
      );
    } catch (_error) {
      if (!stale())
        container.textContent = _(
          'The service check did not complete. Try again.',
        );
    } finally {
      button.disabled = false;
    }
  };
}
