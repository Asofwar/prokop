import { asText } from '../helpers/asText';
import { ProkopShellMethods } from './methods/shell';
import { Prokop } from './types';

// Which servers an unsaved URLTest or Priority group would take (#37). The
// router sorts them with the code that builds the configuration; this block
// only shows the answer in the settings of the group.

// language=CSS
export const GroupPreviewStyles = `
.fkp_group-preview {
    margin-top: 16px;
}

.fkp_group-preview__result > *,
.fkp_group-preview__level > * {
    margin-top: 8px;
}

.fkp_group-preview__level > details {
    margin-left: 16px;
}

.fkp_group-preview summary {
    cursor: pointer;
}

.fkp_group-preview__names {
    margin: 4px 0 0 16px;
    overflow-wrap: anywhere;
}
`;

const count = (list?: unknown[]) => list?.length ?? 0;

function conditionLabel(condition: string) {
  const include = condition.startsWith('include_');
  const parameters = include
    ? _('Include by proxy parameters')
    : _('Exclude by proxy parameters');
  switch (condition.slice('include_'.length)) {
    case 'countries':
      return include ? _('Include countries') : _('Exclude countries');
    case 'outbounds':
      return include ? _('Include servers') : _('Exclude servers');
    case 'regex':
      return include
        ? _('Include by regular expression')
        : _('Exclude by regular expression');
    case 'protocols':
      return `${parameters}: ${_('Protocol')}`;
    case 'transports':
      return `${parameters}: ${_('Transport')}`;
    default:
      return `${parameters}: ${_('Security')}`;
  }
}

function inactiveReason(reason: string) {
  switch (reason) {
    case 'toggle':
      return _('the toggle is off');
    case 'direct':
      return _('the level is a direct connection');
    default:
      return _('not used with the chosen server filtering');
  }
}

function leftOutLabel(reason: string) {
  switch (reason) {
    case 'excluded':
      return _('Excluded by the conditions');
    case 'duplicate':
      return _('Duplicates of another server');
    case 'higher_level':
      return _('Already in a higher level');
    case 'country_unknown':
      return _('Country is not known yet');
    default:
      return _('Do not match the conditions');
  }
}

function warning(text: string) {
  return E('div', { class: 'alert-message warning' }, asText(text));
}

function renderNames(label: string, names: string[], open = false) {
  return names.length
    ? E('details', open ? { open: true } : {}, [
        E('summary', {}, asText(`${label}: ${names.length}`)),
        E(
          'div',
          { class: 'fkp_group-preview__names' },
          asText(names.join(', ')),
        ),
      ])
    : null;
}

function renderLevel(
  level: Prokop.GroupPreviewLevel,
  nodes: string[],
  { open, priority }: { open: boolean; priority: boolean },
) {
  const { before, after } = level;
  const inactive = Object.entries(level.inactive);
  const names = (list: number[]) => list.map((index) => nodes[index]);
  const taken = new Set(after);
  const previous = new Set(before);
  const removed = Object.entries(level.left_out).flatMap(([reason, list]) =>
    list
      .filter((index) => previous.has(index) && !taken.has(index))
      .map((index) => `${nodes[index]} (${leftOutLabel(reason)})`),
  );
  const numbers = level.direct
    ? _('Direct connection')
    : [
        before && `${_('Servers now')}: ${count(before)}`,
        `${_('after the change')}: ${count(after)}`,
        `${_('in total')}: ${nodes.length}`,
      ]
        .filter(Boolean)
        .join(', ');

  return E(
    'details',
    { class: 'fkp_group-preview__level', ...(open ? { open: true } : {}) },
    asText([
      E(
        'summary',
        {},
        level.name
          ? [E('b', {}, asText(level.name)), ` — ${numbers}`]
          : [numbers],
      ),
      priority && !level.direct && !after.length
        ? warning(_('The level is empty: traffic goes to the next one.'))
        : null,
      inactive.length
        ? warning(
            `${_('Filled in, but not applied')}: ${inactive
              .map(
                ([condition, reason]) =>
                  `${conditionLabel(condition)} (${inactiveReason(reason)})`,
              )
              .join('; ')}`,
          )
        : null,
      level.unknown_countries
        ? warning(
            `${_('Servers whose country is not known yet')}: ${level.unknown_countries}. ${_('It is looked up when the settings are applied, so the result may differ.')}`,
          )
        : null,
      renderNames(
        _('Added'),
        before ? names(after.filter((index) => !previous.has(index))) : [],
        true,
      ),
      renderNames(_('Removed'), removed, true),
      renderNames(_('Servers taken'), names(after)),
      ...Object.entries(level.left_out).map(([reason, list]) =>
        renderNames(leftOutLabel(reason), names(list)),
      ),
    ]),
  );
}

export function renderGroupPreview(
  preview: Prokop.GroupPreview,
  draft: Prokop.GroupDraft,
) {
  if (!preview.cached)
    return [
      warning(
        _(
          'No data: the rule has no servers in the applied configuration yet. Save and apply it first.',
        ),
      ),
    ];
  const levels = preview.levels ?? [];
  const priority = draft.kind === 'priority';
  return [
    levels.every((level) => !level.direct && !level.after.length)
      ? warning(
          _('The group has no servers: Prokop will refuse this configuration.'),
        )
      : null,
    ...levels.map((level, index) =>
      renderLevel(level, preview.nodes ?? [], {
        open: draft.current === undefined || draft.current === index,
        priority,
      }),
    ),
  ].filter(Boolean);
}

/**
 * Adds the preview to the settings of a group. `collect` reads the form as it
 * is now, saved or not.
 */
export function attachGroupPreview(
  form: HTMLElement,
  rule: string,
  collect: () => Prokop.GroupDraft,
) {
  // Only the answer to the last request for the current values is shown.
  let request = 0;
  const result = E('div', { class: 'fkp_group-preview__result' });
  result.setAttribute('aria-live', 'polite');
  const show = (...nodes: unknown[]) =>
    result.replaceChildren(...(nodes as Node[]));

  const run = async () => {
    const own = ++request;
    const draft = collect();
    if (!draft.levels.length)
      return show(warning(_('Add at least one level first.')));
    show(E('em', {}, _('Loading...')));
    const { current: _current, ...input } = draft;
    const response = await ProkopShellMethods.groupPreview(rule, input);
    if (own !== request) return;
    if (response.success && response.data.success)
      return show(...renderGroupPreview(response.data, draft));
    const reason = response.success ? response.data.message : response.error;
    show(warning(`${_('The preview failed')}: ${reason || '—'}`));
  };
  const outdated = () => {
    request++;
    show();
  };
  form.addEventListener('widget-change', outdated);
  // Settings of a level open from the list and send no event of this form.
  form.addEventListener(
    'click',
    (event) => {
      if ((event.target as Element).closest('.fkp-connections-dynlist'))
        outdated();
    },
    true,
  );
  form.appendChild(
    E('div', { class: 'fkp_group-preview' }, [
      E(
        'button',
        { type: 'button', class: 'btn cbi-button', click: run },
        _('Preview servers'),
      ),
      E(
        'div',
        { class: 'cbi-value-description' },
        _(
          'Shows which servers of the applied configuration the group would take. Nothing is saved or restarted.',
        ),
      ),
      result,
    ]),
  );
}
