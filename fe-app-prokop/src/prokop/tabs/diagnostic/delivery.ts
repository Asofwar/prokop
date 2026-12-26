import { asText } from '../../../helpers/asText';
import { prettyBytes } from '../../../helpers/prettyBytes';
import { showToast } from '../../../helpers/showToast';
import { ProkopShellMethods } from '../../methods';
import { isReadonlyMode } from '../../services/accessMode.service';
import { Prokop } from '../../types';
import { formatRelativeTime, uiLocale } from '../../ui/time';
import { clientsText, fillText } from '../dashboard/partials/temporaryChoice';
import type { StatusTone } from './statusLabels';

// Delivery from single CDN hosts (#40): what the watched device downloaded
// and what the router measured by its own requests, never mixed. The page
// only shows the result; a server is chosen by the person, for a while.

function speedText(mbps: number) {
  return _('%s Mbit/s').replace(
    '%s',
    mbps.toLocaleString(uiLocale(), { maximumFractionDigits: 1 }),
  );
}

// The form refuses such values, so they were written to UCI by hand.
export function problemText(problem: string) {
  return _('Not watched: the value of %s is not valid').replace(
    '%s',
    `delivery_${problem === 'invalid_speed' ? 'min_mbps' : problem.slice(8)}`,
  );
}

export function reasonText(reason: string, http = '') {
  switch (reason) {
    case 'no_object':
      return _('no public test file is set for these hosts');
    case 'no_reserve':
      return _('the rule has no available reserve server to compare with');
    case 'daily_limit':
      return _('the daily traffic limit of the checks is reached');
    case 'refused':
      return _(
        'the host refused the request (HTTP %s); the next check is in 6 hours at the earliest',
      ).replace('%s', http);
    case 'no_range':
    case 'http_status':
      return (
        _('the host did not send a part of the file') +
        (http ? ` (HTTP ${http})` : '')
      );
    case 'short_body':
      return _('the test file is too small');
    case 'different_answer':
      return _('the answer differs from the one of the other server');
    case 'no_answer':
    case 'transfer_failed':
      return _('there was no complete answer');
    default:
      return _('the check could not run');
  }
}

export function verdictText(check: Prokop.DeliveryCheck): {
  text: string;
  tone: StatusTone;
} {
  const active = check.paths[0]?.name || '';
  const reserve =
    check.paths.find((path) => path.node === check.reserve)?.name || '';
  switch (check.result) {
    case 'recommend':
      return {
        text: fillText(_('Slow through %s, faster through %s in every round'), [
          active,
          reserve,
        ]),
        tone: 'warning',
      };
    case 'all_slow':
      return {
        text: _(
          'Slow through every checked server: another server will not help',
        ),
        tone: 'warning',
      };
    case 'not_confirmed':
      return {
        text: fillText(_('The drop is not confirmed: %s is fast enough'), [
          active,
        ]),
        tone: 'success',
      };
    case 'unstable':
      return {
        text: _('The rounds disagree, so there is no conclusion'),
        tone: 'neutral',
      };
    default:
      return {
        text: fillText(_('The speed of the server is not confirmed: %s'), [
          reasonText(check.reason, check.http),
        ]),
        tone: 'neutral',
      };
  }
}

function transferSpeed(row: Prokop.DeliveryRow) {
  if (row.mbps === null) return asText(_('Only short portions so far'));
  return [
    ...asText(speedText(row.mbps)),
    E(
      'small',
      {},
      asText(
        fillText(_('median of %s, slow: %s'), [
          String(row.measured),
          String(row.slow),
        ]),
      ),
    ),
  ];
}

function renderObserved(rows: Prokop.DeliveryRow[]) {
  return E('table', { class: 'fkp-delivery__table' }, [
    E(
      'thead',
      {},
      E(
        'tr',
        {},
        [
          _('Host and server'),
          _('Downloaded'),
          _('Speed while downloading'),
          _('Last transfer'),
        ].map((title) => E('th', { scope: 'col' }, asText(title))),
      ),
    ),
    E(
      'tbody',
      {},
      [...rows]
        .sort((a, b) => b.at - a.at)
        .map((row) =>
          E('tr', {}, [
            E('td', { class: 'fkp-delivery__host' }, [
              ...asText(row.host),
              E('small', {}, asText(row.name)),
            ]),
            E('td', {}, asText(prettyBytes(row.bytes))),
            E('td', {}, transferSpeed(row)),
            E('td', {}, asText(formatRelativeTime(row.at))),
          ]),
        ),
    ),
  ]);
}

function choiceError(error?: string) {
  return error === 'already_selected'
    ? _('This server is chosen already')
    : _('Failed to switch the node');
}

function renderChoice(rule: Prokop.DeliveryRule, node: string) {
  const scope = E(
    'p',
    { class: 'fkp-diag-hint' },
    asText(
      fillText(
        _(
          'The choice changes the server of the whole rule. It applies to: %s.',
        ),
        [
          clientsText({
            clients: rule.clients,
            excludedClients: rule.excluded,
          }),
        ],
      ),
    ),
  );
  if (isReadonlyMode()) return [scope];
  const duration = E('select', { class: 'cbi-input-select' }, [
    E('option', { value: '1800' }, _('30 minutes')),
    E('option', { value: '7200' }, _('2 hours')),
  ]) as HTMLSelectElement;
  const button = E(
    'button',
    { type: 'button', class: 'btn cbi-button cbi-button-apply' },
    _('Choose for a while'),
  ) as HTMLButtonElement;
  button.onclick = async () => {
    button.disabled = true;
    try {
      const response = await ProkopShellMethods.temporaryNode(
        rule.selector,
        node,
        Number(duration.value),
      );
      if (response.success && response.data.success)
        showToast(
          _('The server is chosen; the dashboard shows when it goes back'),
          'success',
        );
      else
        showToast(
          choiceError(response.success ? response.data.error : undefined),
          'error',
        );
    } catch (_error) {
      showToast(choiceError(), 'error');
    } finally {
      button.disabled = false;
    }
  };
  return [
    scope,
    E('div', { class: 'fkp-route__form' }, [
      E('label', { class: 'fkp-diag-field' }, [
        E('span', {}, _('How long the choice lasts')),
        duration,
      ]),
      button,
    ]),
  ];
}

function renderCheck(rule: Prokop.DeliveryRule, check: Prokop.DeliveryCheck) {
  const verdict = verdictText(check);
  const measured = check.paths.filter((path) => path.measured || path.reason);
  return [
    E('p', { class: 'fkp-delivery__check' }, [
      E('strong', {}, asText(check.host)),
    ]),
    E('p', {}, [
      E(
        'strong',
        { class: `fkp-diag-text--${verdict.tone}` },
        asText(verdict.text),
      ),
      ...asText(` · ${formatRelativeTime(check.at)}`),
    ]),
    ...(measured.length
      ? [
          E(
            'dl',
            { class: 'fkp-route__facts' },
            measured.flatMap((path) => [
              E('dt', {}, asText(path.name)),
              E('dd', {}, [
                E(
                  'span',
                  {},
                  asText(
                    path.mbps === null
                      ? reasonText(path.reason, check.http)
                      : speedText(path.mbps),
                  ),
                ),
                path.mbps === null
                  ? ''
                  : E(
                      'small',
                      {},
                      asText(
                        fillText(_('median, rounds: %s'), [
                          String(path.measured),
                        ]),
                      ),
                    ),
              ]),
            ]),
          ),
        ]
      : []),
    ...(check.result === 'recommend' ? renderChoice(rule, check.reserve) : []),
  ];
}

export function renderDeliveryRule(rule: Prokop.DeliveryRule) {
  const title = E('h4', {}, asText(rule.label || rule.section));
  if (rule.problem)
    return E('div', { class: 'fkp-delivery' }, [
      title,
      E(
        'p',
        { class: 'fkp-diag-text--error' },
        asText(problemText(rule.problem)),
      ),
    ]);
  return E('div', { class: 'fkp-delivery' }, [
    title,
    E(
      'p',
      { class: 'fkp-diag-hint' },
      asText(
        fillText(_('Device %s, hosts %s, slow below %s'), [
          rule.device,
          rule.host,
          speedText(rule.limit),
        ]),
      ),
    ),
    rule.observed.length
      ? renderObserved(rule.observed)
      : E(
          'p',
          {},
          _('The device has not downloaded from these hosts through the rule.'),
        ),
    ...(rule.checks.length
      ? [
          E('h5', {}, _('Checks by the router')),
          ...[...rule.checks]
            .sort((a, b) => b.at - a.at)
            .flatMap((check) => renderCheck(rule, check)),
        ]
      : []),
  ]);
}

export function initDelivery() {
  const button = document.getElementById(
    'delivery-refresh',
  ) as HTMLButtonElement | null;
  const container = document.getElementById('delivery-result');
  if (!button || !container || button.onclick) return;

  const refresh = async () => {
    button.disabled = true;
    try {
      const response = await ProkopShellMethods.deliveryStatus();
      if (!response.success || !Array.isArray(response.data?.rules))
        throw Error();
      const { rules } = response.data;
      container.replaceChildren(
        ...(rules.length
          ? rules.map(renderDeliveryRule)
          : asText(
              _(
                'No rule watches the delivery. Turn it on in the settings of a rule with a connection: "Node probe for diagnostics", then "Watch video delivery by CDN host".',
              ),
            )),
      );
    } catch (_error) {
      container.textContent = _('The state could not be read. Try again.');
    } finally {
      button.disabled = false;
    }
  };
  button.onclick = refresh;
  void refresh();
}
