import { asText } from '../../../../helpers/asText';
import { Prokop } from '../../../types';
import { formatShortDateTime } from '../../../ui/time';

// A choice of a server that ends by itself (#36). The router keeps the
// timer; the page only says how long and shows what the router reports.
const DAY = 86400;

// How long the next choice in a rule lasts: '' until it is changed, a number
// of seconds, or a time of day. Cards are redrawn on every refresh, so the
// setting lives here. A choice resets it.
const durations = new Map<string, string>();

// One pass, so that a server name with %s in it stays as it is.
export function fillText(template: string, values: string[]) {
  let next = 0;
  return template.replace(/%s/g, () => values[next++] ?? '');
}

export function choiceSeconds(sectionName: string, now = new Date()) {
  const value = durations.get(sectionName) || '';
  const [hours, minutes] = value.split(':').map(Number);
  if (!value.includes(':')) return Number(value) || 0;
  const end = new Date(now);
  end.setHours(hours, minutes, 0, 0);
  // A minute is the shortest choice the router accepts.
  if (end.getTime() - now.getTime() < 60000) end.setDate(end.getDate() + 1);
  return Math.min(DAY, Math.round((end.getTime() - now.getTime()) / 1000));
}

export function setChoiceDuration(sectionName: string, value: string) {
  durations.set(sectionName, value);
}

export function clientsText({
  clients,
  excludedClients,
}: Pick<Prokop.OutboundGroup, 'clients' | 'excludedClients'>) {
  if (clients?.length) return clients.join(', ');
  return excludedClients?.length
    ? _('all devices except %s').replace('%s', () => excludedClients.join(', '))
    : _('all devices');
}

export function renderTemporaryChoice(
  section: Prokop.OutboundGroup,
  onReturn?: () => void,
) {
  const choice = section.temporaryChoice;
  if (!choice) return undefined;
  const text = choice.previousMissing
    ? fillText(
        _(
          'The temporary choice is over, but the previous one, %s, is gone after an update. The current choice stays: choose a server or a group.',
        ),
        [choice.previousName],
      )
    : fillText(
        _('Temporary choice: %s until %s, then back to %s. It applies to: %s.'),
        [
          choice.nodeName,
          formatShortDateTime(choice.until) || '—',
          choice.previousName,
          clientsText(section),
        ],
      );
  return E(
    'div',
    { class: 'fkp_dashboard-page__temporary-choice', role: 'status' },
    [
      E('span', {}, asText(text)),
      ...(onReturn && !choice.previousMissing
        ? [
            E(
              'button',
              {
                type: 'button',
                class: 'btn cbi-button',
                click: (event: Event) => {
                  (event.currentTarget as HTMLButtonElement).disabled = true;
                  onReturn();
                },
              },
              asText(_('Return now')),
            ),
          ]
        : []),
    ],
  );
}

export function renderChoiceDuration(section: Prokop.OutboundGroup) {
  const key = section.sectionName;
  const value = () => durations.get(key) || '';
  const hintText = () => {
    const back =
      section.temporaryChoice?.previousName ||
      section.outbounds.find((outbound) => outbound.selected)?.displayName;
    return value() && back
      ? fillText(
          _(
            'Choose a server below: later the rule returns to %s. It applies to: %s.',
          ),
          [back, clientsText(section)],
        )
      : '';
  };
  const set = (next: string) => {
    setChoiceDuration(key, next);
    time.hidden = !next.includes(':');
    time.value = next.includes(':') ? next : '';
    hint.textContent = hintText();
  };
  const timed = value().includes(':');
  const time = E('input', {
    type: 'time',
    class: 'cbi-input-text',
    'aria-label': _('Until a set time'),
    value: timed ? value() : '',
    hidden: timed ? undefined : true,
  }) as HTMLInputElement;
  // An emptied field is no deadline; keep the last one.
  time.onchange = () => set(time.value || value());
  const hint = E('small', {}, asText(hintText()));
  const options: [string, string][] = [
    ['', _('Until changed')],
    ['1800', _('30 minutes')],
    ['7200', _('2 hours')],
    ['time', _('Until a set time')],
  ];
  const chosen = timed ? 'time' : value();
  const inHour = () => {
    const at = new Date(Date.now() + 3600000);
    return [at.getHours(), at.getMinutes()]
      .map((part) => String(part).padStart(2, '0'))
      .join(':');
  };
  const select = E(
    'select',
    { 'aria-label': _('How long the choice lasts') },
    options.map(([option, label]) =>
      E(
        'option',
        { value: option, selected: option === chosen ? true : undefined },
        asText(label),
      ),
    ),
  ) as HTMLSelectElement;
  select.onchange = () =>
    set(select.value === 'time' ? inHour() : select.value);
  return E('div', { class: 'fkp_dashboard-page__choice-duration' }, [
    E('label', {}, [...asText(`${_('Choice lasts')}: `), select]),
    time,
    hint,
  ]);
}
