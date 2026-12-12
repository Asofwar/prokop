import { asText } from '../../../helpers/asText';
import { isPageHidden } from '../../../helpers/isPageHidden';
import { onMount, preserveScrollForPage } from '../../../helpers';
import { replaceChildrenKeepingFocus } from '../../../helpers/replaceChildrenKeepingFocus';
import { showToast } from '../../../helpers/showToast';
import { openProkopPage } from '../../helpers/navigation';
import { createDomainPicker } from './domainPicker';
import { isActiveLuciTab } from '../../helpers/isActiveLuciTab';
import { ProkopShellMethods } from '../../methods';
import { logger, store, StoreType } from '../../services';
import { isReadonlyMode } from '../../services/accessMode.service';
import { Prokop } from '../../types';
import { confirmAction } from '../../ui/confirmAction';
import { renderOverflowMenu } from '../../ui/overflowMenu';
import { renderStatus } from '../../ui/status';
import {
  renderEmptyState,
  renderErrorState,
  renderLoadingState,
} from '../../ui/states';
import {
  formatDateTime as formatTime,
  formatRelativeTime,
} from '../../ui/time';
import { historyItems } from '../history/model';
import { field, modalActions } from './dialog';
import {
  applyConfirmation,
  applyPhaseLabel,
  applyResultView,
  candidateRows,
  confidenceLabel,
  COOLDOWN_CHOICES,
  durationChoices,
  durationLabel,
  groupCards,
  INTERVAL_CHOICES,
  modeDescription,
  modeLabel,
  MODES,
  mutationErrorText,
  OBSERVATION_CHOICES,
  refreshPlan,
  outsideReasonText,
  recordedApplyView,
  rollbackConfirmation,
  rollbackResultView,
  strategyLabel,
  targetIdFor,
  targetRows,
  ruleListLabel,
  listErrorText,
  runProgressView,
  type RunProgressView,
  workerView,
  applyRunning,
  stateNotSavedText,
  clockWarning,
  type ApplyResultView,
  type GroupCard,
  type TargetRow,
} from './model';

const REFRESH_INTERVAL_MS = 15000;
// While a check runs (a scheduled one too) its progress is followed closely.
const RUNNING_REFRESH_INTERVAL_MS = 3000;
let statusLoadedAt = 0;
// Group membership needs a DNS lookup per target on the router: refreshed
// less often, and after every change.
const GROUPS_REFRESH_INTERVAL_MS = 120000;
const JOB_POLL_INTERVAL_MS = 2000;
// A run measures every candidate of every target of the chosen groups.
const JOB_TIMEOUT_MS = 20 * 60 * 1000;
const HISTORY_LIMIT = 5;

let mounted = false;
let mountId = 0;
let refreshTimer: ReturnType<typeof setInterval> | null = null;
let status: Prokop.AutotuneStatus | null = null;
let statusFailed = false;
let live: Prokop.AutotuneGroups | null = null;
let liveFailed = false;
let liveLoadedAt = 0;
let liveLoading = false;
let history: Prokop.HistoryResult | null = null;
let historyFailed = false;
let busy = false;
// Scope of the check started from this page ("all" or a group), if any.
let runningScope: string | null = null;
// The manual apply running now (started here or found running on load).
let applying: {
  group: string;
  candidate: string | null;
  job: string;
  progress: Prokop.AutotuneJob['progress'] | null;
} | null = null;
// The outcome of the last manual apply, shown on its group card.
let applyNotice: { group: string; view: ApplyResultView } | null = null;
// The administrator's rollback of the recorded apply is running.
let rollingBack = false;

// No other change while a change, a check, an apply or a rollback runs, also
// a scheduled apply this page did not start: a policy or target change during
// its check would end it as needs_attention (UC-113).
function locked() {
  return (
    busy ||
    Boolean(runningScope) ||
    Boolean(applying) ||
    rollingBack ||
    applyRunning(status)
  );
}

function replace(id: string, ...nodes: Node[]) {
  const container = document.getElementById(id);
  if (container)
    preserveScrollForPage(() =>
      replaceChildrenKeepingFocus(container, ...nodes),
    );
}

function timeNode(timestamp: number) {
  return E(
    'span',
    { class: 'fkp-autotune__time', title: formatTime(timestamp) },
    asText(formatRelativeTime(timestamp)),
  );
}

// withHistory false: a refresh while a check runs keeps the history it has.
async function loadStatus(withHistory = true) {
  const id = mountId;
  statusLoadedAt = Date.now();
  const [statusResponse, historyResponse] = await Promise.allSettled([
    ProkopShellMethods.autotuneStatus(),
    withHistory ? ProkopShellMethods.getHistory() : Promise.resolve(null),
  ]);
  if (!mounted || id !== mountId) return;

  const next =
    statusResponse.status === 'fulfilled' && statusResponse.value.success
      ? statusResponse.value.data
      : null;
  status = next && next.status === 'ok' && next.policy ? next : null;
  statusFailed = !status;
  if (withHistory) {
    const events =
      historyResponse.status === 'fulfilled' && historyResponse.value?.success
        ? historyResponse.value.data
        : null;
    history = events && Array.isArray(events.events) ? events : null;
    historyFailed = !history;
  }
  resumeApply();
  renderAll();
  // A scheduled check has just ended: its result is in the history now.
  if (
    !withHistory &&
    status?.worker?.state !== 'running' &&
    runningScope === null
  )
    void loadStatus(true);
}

async function loadGroups() {
  if (liveLoading) return;
  const id = mountId;
  liveLoading = true;
  try {
    const response = await ProkopShellMethods.autotuneGroups();
    if (!mounted || id !== mountId) return;
    const data = response.success ? response.data : null;
    live = data && data.status === 'ok' && data.groups ? data : null;
    liveFailed = !live;
    liveLoadedAt = Date.now();
  } finally {
    liveLoading = false;
  }
  if (mounted && id === mountId) renderAll();
}

async function loadAll() {
  await Promise.all([loadStatus(), loadGroups()]);
}

// ---- actions -----------------------------------------------------------

async function mutate(
  action: () => Promise<Prokop.MethodResponse<Prokop.AutotuneMutationResult>>,
  success: string,
) {
  if (locked()) return false;
  busy = true;
  renderAll();
  let ok = false;
  try {
    const result = await action();
    const data = result.success ? result.data : null;
    ok = data?.status === 'ok';
    if (ok) showToast(success, 'success');
    else showToast(mutationErrorText(data?.reason), 'error', 8000);
  } catch (error) {
    logger.error('[AUTOTUNE]', 'action failed', error);
    showToast(mutationErrorText(undefined), 'error');
  } finally {
    busy = false;
  }
  await loadAll();
  return ok;
}

async function setMode(mode: Prokop.AutotuneMode) {
  if (!status || status.policy.mode === mode) return;
  if (mode === 'auto') {
    const confirmed = await confirmAction({
      title: _('Turn on automatic mode?'),
      message: _(
        'Prokop will change the strategy of existing DPI rules by itself, only after several confirmations in a row, with a production check and automatic rollback.',
      ),
      consequences: [
        _(
          'It never creates or deletes rules, never turns DPI bypass off and never moves targets between rules.',
        ),
        // 'Label: value' keeps the Russian agreement right for any number.
        _('Changes per day: at most %d; a rolled back strategy waits %s.')
          .replace('%d', String(status.policy.max_applies_per_day))
          .replace('%s', durationLabel(status.policy.cooldown)),
        _('Changes are made only by scheduled checks, one group at a time.'),
        _(
          'After a change Prokop keeps checking it for %s; a strategy that fails twice in a row is rolled back.',
        ).replace('%s', durationLabel(status.policy.observation ?? '1h')),
      ],
      confirmLabel: _('Turn on'),
    });
    if (!confirmed) return;
  }
  await mutate(
    () => ProkopShellMethods.autotunePolicySet('mode', mode),
    _('Autotune mode changed'),
  );
}

async function pollJob(jobId: string) {
  const started = Date.now();
  while (mounted && Date.now() - started < JOB_TIMEOUT_MS) {
    await new Promise((resolve) => setTimeout(resolve, JOB_POLL_INTERVAL_MS));
    const response = await ProkopShellMethods.autotuneRunStatus(jobId);
    const job = response.success ? response.data.job : undefined;
    if (!job) continue;
    if (job.state === 'finished') {
      const result = job.result;
      if (result?.status === 'ok' && result.result === 'completed')
        showToast(_('Check completed'), 'success');
      else if (result?.status === 'busy')
        showToast(_('A check is already running.'), 'warning', 6000);
      // Its results are not recorded, or it could not begin (UC-074).
      else if (result?.reason === 'state_write_failed')
        showToast(
          `${_('The check did not complete')}. ${stateNotSavedText()}`,
          'error',
          8000,
        );
      else if (result?.result === 'skipped')
        showToast(
          _('The check was postponed. See the state above.'),
          'warning',
          8000,
        );
      else showToast(_('The check did not complete'), 'error', 8000);
      return;
    }
    if (job.state === 'lost') {
      showToast(_('The check stopped unexpectedly'), 'error', 8000);
      return;
    }
    // The progress is followed by the page's refresh tick, not here too.
  }
}

// ---- manual apply ------------------------------------------------------

function toastType(tone: ApplyResultView['tone']) {
  return tone === 'neutral' ? 'info' : tone;
}

async function pollApply() {
  const started = Date.now();
  while (mounted && applying && Date.now() - started < JOB_TIMEOUT_MS) {
    const current = applying;
    const response = await ProkopShellMethods.autotuneRunStatus(current.job);
    const job = response.success ? response.data.job : undefined;
    if (!mounted || applying !== current) return;
    if (job && (job.state === 'finished' || job.state === 'lost')) {
      const view = applyResultView(
        job.state === 'finished' ? job.result : null,
        job.result?.candidate ?? current.candidate,
      );
      applying = null;
      applyNotice = { group: current.group, view };
      showToast(
        view.text,
        toastType(view.tone),
        view.attention ? 15000 : 10000,
      );
      await loadAll();
      return;
    }
    if (job?.progress) {
      current.progress = job.progress;
      renderAll();
    }
    await new Promise((resolve) => setTimeout(resolve, JOB_POLL_INTERVAL_MS));
  }
}

// A page opened (or reloaded) while a manual apply runs follows it.
function resumeApply() {
  const worker = status?.worker;
  if (
    applying ||
    !worker ||
    worker.state !== 'running' ||
    worker.kind !== 'apply' ||
    !worker.job
  )
    return;
  applying = {
    group: worker.group ?? worker.scope ?? '',
    candidate: worker.candidate ?? null,
    job: worker.job,
    progress: null,
  };
  void pollApply();
}

async function applyGroup(card: GroupCard) {
  if (locked() || !card.applyCandidate) return;
  const confirmed = await confirmAction(applyConfirmation(card));
  if (!confirmed || locked()) return;
  applyNotice = null;
  busy = true;
  renderAll();
  try {
    const response = await ProkopShellMethods.autotuneApplyAsync(card.id);
    const data = response.success ? response.data : null;
    if (data?.status === 'ok' && data.job) {
      applying = {
        group: card.id,
        candidate: card.applyCandidate,
        job: data.job,
        progress: null,
      };
    } else if (data?.status === 'busy') {
      showToast(_('Another autotune operation is running.'), 'warning', 6000);
    } else {
      showToast(_('Could not start the apply'), 'error', 8000);
    }
  } catch (error) {
    logger.error('[AUTOTUNE]', 'apply failed', error);
    showToast(_('Could not start the apply'), 'error', 8000);
  } finally {
    busy = false;
  }
  renderAll();
  if (applying) await pollApply();
}

// ---- rollback of the recorded apply ---------------------------------------

function recordedGroupTitle(apply: Prokop.AutotuneRecordedApply) {
  if (!apply.group) return null;
  return (
    live?.groups[apply.group]?.label ??
    status?.groups?.[apply.group]?.label ??
    apply.group
  );
}

async function rollbackApply() {
  const apply = status?.apply;
  if (locked() || !apply?.rollback) return;
  const confirmed = await confirmAction(
    rollbackConfirmation(apply, recordedGroupTitle(apply)),
  );
  if (!confirmed || locked()) return;
  rollingBack = true;
  renderAll();
  try {
    const response = await ProkopShellMethods.autotuneRollback();
    const view = rollbackResultView(response.success ? response.data : null);
    showToast(view.text, toastType(view.tone), view.attention ? 15000 : 10000);
  } catch (error) {
    logger.error('[AUTOTUNE]', 'rollback failed', error);
    // No answer: the rollback may still run on the router.
    const view = rollbackResultView(null);
    showToast(view.text, toastType(view.tone), 10000);
  } finally {
    rollingBack = false;
  }
  if (mounted) await loadAll();
}

async function runCheck(scope: string) {
  if (locked()) return;
  runningScope = scope;
  renderAll();
  try {
    const response = await ProkopShellMethods.autotuneRunAsync(scope);
    const data = response.success ? response.data : null;
    if (data?.status === 'ok' && data.job) {
      showToast(
        _(
          'Check started. Targets are measured in isolation; production traffic is not changed.',
        ),
        'info',
        6000,
      );
      await pollJob(data.job);
    } else if (data?.status === 'busy') {
      showToast(_('A check is already running.'), 'warning', 6000);
    } else {
      showToast(_('Could not start the check'), 'error', 8000);
    }
  } catch (error) {
    logger.error('[AUTOTUNE]', 'run failed', error);
    showToast(_('Could not start the check'), 'error', 8000);
  } finally {
    runningScope = null;
  }
  if (mounted) await loadAll();
}

function select(name: string, choices: [string, string][], value: string) {
  return E(
    'select',
    { class: 'cbi-input-select', name },
    choices.map(([key, label]) =>
      E(
        'option',
        { value: key, selected: key === value ? true : undefined },
        asText(label),
      ),
    ),
  ) as HTMLSelectElement;
}

function numberInput(name: string, value: number, min: number, max: number) {
  return E('input', {
    class: 'cbi-input-text',
    type: 'number',
    name,
    min: String(min),
    max: String(max),
    step: '1',
    value: String(value),
  }) as HTMLInputElement;
}

function showPolicyEditor() {
  if (!status) return;
  const policy = status.policy;
  const controls = {
    interval: select(
      'interval',
      durationChoices(INTERVAL_CHOICES, policy.interval).map((v) => [
        v,
        durationLabel(v),
      ]),
      policy.interval,
    ),
    confirmations: numberInput('confirmations', policy.confirmations, 2, 10),
    min_confidence: select(
      'min_confidence',
      [
        ['high', confidenceLabel('high')],
        ['medium', confidenceLabel('medium')],
      ],
      policy.min_confidence,
    ),
    max_applies_per_day: numberInput(
      'max_applies_per_day',
      policy.max_applies_per_day,
      0,
      5,
    ),
    cooldown: select(
      'cooldown',
      durationChoices(COOLDOWN_CHOICES, policy.cooldown).map((v) => [
        v,
        durationLabel(v),
      ]),
      policy.cooldown,
    ),
    probes: numberInput('probes', policy.probes, 3, 7),
    observation: select(
      'observation',
      durationChoices(OBSERVATION_CHOICES, policy.observation ?? '1h').map(
        (v) => [v, durationLabel(v)],
      ),
      policy.observation ?? '1h',
    ),
  };

  const save = async () => {
    const changes: [string, string][] = [];
    for (const [key, control] of Object.entries(controls)) {
      const current = String(policy[key as keyof Prokop.AutotunePolicy]);
      if (control.value !== current) changes.push([key, control.value]);
    }
    ui.hideModal();
    if (!changes.length) return;
    // One option per call: each is validated and committed on its own.
    for (const [key, value] of changes) {
      const ok = await mutate(
        () => ProkopShellMethods.autotunePolicySet(key, value),
        _('Policy saved'),
      );
      if (!ok) break;
    }
  };

  ui.showModal(_('Autotune policy'), [
    E('div', { class: 'fkp-autotune__form' }, [
      ...field(_('Check every'), controls.interval),
      ...field(
        _('Confirmations'),
        controls.confirmations,
        _('The same result this many checks in a row (2–10).'),
      ),
      ...field(
        _('Minimum confidence'),
        controls.min_confidence,
        _(
          'For recommendations. Automatic apply always requires high confidence.',
        ),
      ),
      ...field(
        _('Automatic changes per day'),
        controls.max_applies_per_day,
        _('0–5; 0 turns automatic changes off.'),
      ),
      ...field(
        _('Pause after a rollback'),
        controls.cooldown,
        _(
          'A rolled back strategy is not applied again before this time passes.',
        ),
      ),
      ...field(
        _('Probes per strategy'),
        controls.probes,
        _('3–7 attempts per strategy and target in each check.'),
      ),
      ...field(
        _('Observation after a change'),
        controls.observation,
        _(
          'Automatic mode checks a changed strategy every 15 minutes for this long and rolls it back after two failures in a row.',
        ),
      ),
    ]),
    modalActions(() => void save(), _('Save')),
  ] as unknown as HTMLElement);
}

function showTargetEditor(target?: Prokop.AutotuneTarget) {
  if (!status) return;
  const lists = status.lists ?? [];
  // A domain, or a list of a DPI rule measured through a few of its domains.
  const kind = E('select', { class: 'cbi-input-select', name: 'kind' }, [
    E('option', { value: 'host' }, _('Domain')),
    E(
      'option',
      { value: 'list', disabled: lists.length ? undefined : true },
      _('List of a rule'),
    ),
  ]) as HTMLSelectElement;
  kind.value = target?.rule_set ? 'list' : 'host';
  const ruleSet = E('select', { class: 'cbi-input-select', name: 'rule_set' }, [
    ...lists.map((l) =>
      E('option', { value: l.tag }, asText(ruleListLabel(l.tag, lists))),
    ),
    // A configured list the routing no longer sends to a DPI rule.
    ...(target?.rule_set && !lists.some((l) => l.tag === target.rule_set)
      ? [
          E(
            'option',
            { value: target.rule_set },
            asText(ruleListLabel(target.rule_set, lists)),
          ),
        ]
      : []),
  ]) as HTMLSelectElement;
  if (target?.rule_set) ruleSet.value = target.rule_set;
  const sample = E('input', {
    class: 'cbi-input-text',
    type: 'number',
    min: '1',
    max: '8',
    name: 'sample',
    value: String(target?.sample ?? 3),
  }) as HTMLInputElement;
  // Domains of the list: a sample taken automatically, or chosen by hand.
  const choice = select(
    'domain_choice',
    [
      ['auto', _('Automatically')],
      ['manual', _('Choose from the list')],
    ],
    target?.pins?.length ? 'manual' : 'auto',
  ) as HTMLSelectElement;
  const picker = createDomainPicker(
    target?.pins ?? [],
    async (tag) => {
      const response = await ProkopShellMethods.autotuneListDomains(tag);
      const data = response.success ? response.data : null;
      return data?.status === 'ok'
        ? {
            domains: data.domains ?? [],
            truncated: data.truncated === true,
            error: null,
          }
        : {
            domains: [],
            truncated: false,
            error: data?.reason ?? 'list_unreadable',
          };
    },
    listErrorText,
  );
  const host = E('input', {
    class: 'cbi-input-text',
    type: 'text',
    name: 'host',
    value: target?.host ?? '',
    placeholder: 'youtube.com',
    autocomplete: 'off',
  }) as HTMLInputElement;
  const resolver = E('input', {
    class: 'cbi-input-text',
    type: 'text',
    name: 'resolver',
    value: target?.resolver ?? '',
    placeholder: _('Router DNS'),
    autocomplete: 'off',
  }) as HTMLInputElement;
  // A large object of the site: the check fetches its first 64 KB, so a
  // transfer the DPI cuts after 16-20 KB shows (autotune/probe.uc).
  const largePath = E('input', {
    class: 'cbi-input-text',
    type: 'text',
    name: 'large_path',
    value: target?.large?.path ?? '',
    placeholder: '/static/app.js',
    autocomplete: 'off',
  }) as HTMLInputElement;
  const watchRate = E('input', {
    class: 'cbi-input-text',
    type: 'number',
    min: '1',
    max: '100000000',
    name: 'watch_min_bps',
    value: String(target?.watch_min_bps ?? ''),
    autocomplete: 'off',
  }) as HTMLInputElement;
  const enabled = E('input', {
    type: 'checkbox',
    name: 'enabled',
    checked: target ? (target.enabled ? true : undefined) : true,
  }) as HTMLInputElement;

  const save = async () => {
    const isList = kind.value === 'list';
    const value = host.value.trim().toLowerCase();
    if (!isList && !value) {
      showToast(mutationErrorText('invalid_host'), 'error');
      return;
    }
    if (isList && !ruleSet.value) {
      showToast(mutationErrorText('invalid_rule_set'), 'error');
      return;
    }
    if (
      !isList &&
      (watchRate.validity?.badInput ||
        (watchRate.value &&
          (!largePath.value.trim() || !watchRate.checkValidity())))
    ) {
      showToast(mutationErrorText('invalid_watch_rate'), 'error');
      return;
    }
    const manual = choice.value === 'manual';
    if (isList && manual && !picker.selected().length) {
      showToast(_('Choose at least one domain of the list.'), 'error');
      return;
    }
    ui.hideModal();
    const taken = status?.targets.map((t) => t.id) ?? [];
    const id =
      target?.id ??
      (isList
        ? targetIdFor(ruleSet.value.replace(/-ruleset$/, ''), taken, 'l_')
        : targetIdFor(value, taken));
    await mutate(
      () =>
        ProkopShellMethods.autotuneTargetSet(
          id,
          isList ? '' : value,
          enabled.checked,
          resolver.value.trim(),
          isList
            ? {
                ruleSet: ruleSet.value,
                sample: sample.value.trim(),
                pins: manual ? picker.selected() : [],
              }
            : undefined,
          isList
            ? undefined
            : {
                path: largePath.value.trim(),
                rate: watchRate.value.trim(),
                // A size set in the configuration is kept with its path.
                bytes:
                  target?.large &&
                  target.large.path === largePath.value.trim() &&
                  target.large.min_bytes !== 32768
                    ? String(target.large.min_bytes)
                    : '',
              },
        ),
      _('Target saved'),
    );
  };

  const hostFields = [
    ...field(
      _('Domain'),
      host,
      _('A site or service checked through the DPI rule that routes it.'),
    ),
    ...field(
      _('Large file of the site'),
      largePath,
      _(
        'Optional path of a file larger than 32 KB on this site, for example a script or a font. The check downloads its first 64 KB and finds a DPI that cuts transfers after 16-20 KB.',
      ),
    ),
    ...field(
      _('Minimum transfer rate, bytes/s'),
      watchRate,
      _(
        'Optional. Use a public file without tokens. After three failed scheduled checks, Prokop retests the whole rule in isolation. Applying a change requires two distinct sites.',
      ),
    ),
  ];
  const listFields = [
    ...field(
      _('List'),
      ruleSet,
      _(
        'A list of a DPI rule. Each check takes a few of its domains; keywords and regular expressions are skipped.',
      ),
    ),
    ...field(_('Which domains to check'), choice),
  ];
  const autoFields = field(
    _('Domains to check'),
    sample,
    _(
      '1–8 domains, spread evenly over the list; a domain without an address is replaced by the next one.',
    ),
  );
  const manualFields = field(
    _('Domains of the list'),
    picker.element,
    _('Up to 8 domains; exactly these are checked.'),
  );
  const show = (els: Node[], visible: boolean) => {
    for (const el of els)
      (el as HTMLElement).style.display = visible ? '' : 'none';
  };
  const showKind = () => {
    const isList = kind.value === 'list';
    const manual = choice.value === 'manual';
    show(hostFields, !isList);
    show(listFields, isList);
    show(autoFields, isList && !manual);
    show(manualFields, isList && manual);
    if (isList && manual && ruleSet.value) void picker.show(ruleSet.value);
  };
  kind.addEventListener('change', showKind);
  choice.addEventListener('change', showKind);
  ruleSet.addEventListener('change', showKind);
  showKind();

  ui.showModal(asText(target ? _('Edit target') : _('Add target')), [
    E('div', { class: 'fkp-autotune__form' }, [
      ...field(
        _('What to check'),
        kind,
        lists.length
          ? _(
              'A domain, or a list of a DPI rule measured through a few of its domains.',
            )
          : _('No DPI rule has a downloaded list; only domains can be added.'),
      ),
      ...hostFields,
      ...listFields,
      ...autoFields,
      ...manualFields,
      ...field(
        _('DNS server for checks'),
        resolver,
        _(
          'Optional IPv4 address. By default the first IPv4 DNS server of Prokop is used.',
        ),
      ),
      ...field(_('Enabled'), enabled),
    ]),
    modalActions(() => void save(), _('Save')),
  ] as unknown as HTMLElement);
}

async function removeTarget(target: Prokop.AutotuneTarget) {
  const confirmed = await confirmAction({
    title: _('Remove target?'),
    message: `${target.host ?? ruleListLabel(target.rule_set ?? target.id, status?.lists)}. ${_('Its measurements are deleted as well. Routing rules are not changed.')}`,
    confirmLabel: _('Remove'),
    danger: true,
  });
  if (!confirmed) return;
  await mutate(
    () => ProkopShellMethods.autotuneTargetRemove(target.id),
    _('Target removed'),
  );
}

function showCandidates(target: Prokop.AutotuneTarget) {
  const last = target.last;
  if (!last) return;
  const rows = candidateRows(last);
  ui.showModal(asText(`${target.host ?? target.id}: ${_('last check')}`), [
    E(
      'p',
      { class: 'fkp-autotune__muted' },
      asText(
        `${formatTime(last.at)} · ${_('measured in isolation from production traffic')}`,
      ),
    ),
    rows.length
      ? E('div', { class: 'fkp-autotune__table-wrap' }, [
          E('table', { class: 'table fkp-autotune__table' }, [
            E('tr', { class: 'tr table-titles' }, [
              E('th', { class: 'th' }, _('Strategy')),
              E('th', { class: 'th' }, _('Successful')),
              E('th', { class: 'th' }, _('Stability')),
              E('th', { class: 'th' }, _('TLS, median')),
            ]),
            ...rows.map((row) =>
              E('tr', { class: 'tr' }, [
                E(
                  'td',
                  { class: 'td' },
                  asText(row.selected ? `${row.name} ★` : row.name),
                ),
                E('td', { class: 'td' }, asText(row.result)),
                E('td', { class: 'td' }, renderStatus(row.stability)),
                E('td', { class: 'td' }, asText(row.latency)),
              ]),
            ),
          ]),
        ])
      : E('p', {}, _('No strategies were measured')),
    E('div', { class: 'right fkp-confirm__actions' }, [
      E(
        'button',
        {
          type: 'button',
          class: 'btn cbi-button',
          click: () => ui.hideModal(),
        },
        _('Close'),
      ),
    ]),
  ] as unknown as HTMLElement);
}

// ---- rendering ---------------------------------------------------------

function policySummary(policy: Prokop.AutotunePolicy) {
  return [
    // 'Label: value' keeps the Russian agreement right for any number.
    _('check interval: %s').replace('%s', durationLabel(policy.interval)),
    _('%d confirmations').replace('%d', String(policy.confirmations)),
    _('automatic changes per day: up to %d').replace(
      '%d',
      String(policy.max_applies_per_day),
    ),
    _('pause after a rollback %s').replace(
      '%s',
      durationLabel(policy.cooldown),
    ),
    ...(policy.mode === 'auto'
      ? [
          _('observation after a change %s').replace(
            '%s',
            durationLabel(policy.observation ?? '1h'),
          ),
        ]
      : []),
  ].join(' · ');
}

function renderState() {
  const readonly = isReadonlyMode();
  if (!status) {
    replace(
      'autotune-state',
      statusFailed
        ? renderErrorState(
            _('Autotune state is unavailable'),
            () => void loadAll(),
          )
        : renderLoadingState(),
    );
    replace('autotune-state-actions');
    return;
  }

  const policy = status.policy;
  const worker = workerView(status.worker);
  const facts: [string, Node | string][] = [
    [
      _('Mode'),
      readonly
        ? modeLabel(policy.mode)
        : E(
            'div',
            {
              class: 'fkp-autotune__modes',
              role: 'group',
              'aria-label': _('Mode'),
            },
            MODES.map((mode) =>
              E(
                'button',
                {
                  type: 'button',
                  class: 'btn cbi-button',
                  'aria-pressed': mode === policy.mode ? 'true' : 'false',
                  disabled: locked() ? true : undefined,
                  click: () => void setMode(mode),
                },
                asText(modeLabel(mode)),
              ),
            ),
          ),
    ],
    [
      '',
      E(
        'p',
        { class: 'fkp-autotune__muted' },
        asText(modeDescription(policy.mode)),
      ),
    ],
    [_('Policy'), policySummary(policy)],
  ];
  if (rollingBack)
    facts.push([
      _('State'),
      renderStatus({
        label: _('Rolling back the last change'),
        tone: 'loading',
      }),
    ]);
  else if (applying)
    facts.push([
      _('State'),
      renderStatus({ label: _('Applying a strategy'), tone: 'loading' }),
    ]);
  else if (runningScope || status.worker?.state === 'running') {
    const run = runProgressView(status.worker, Math.floor(Date.now() / 1000));
    facts.push([
      _('State'),
      run
        ? renderRunProgress(run)
        : renderStatus(
            worker ?? { label: _('Checking targets'), tone: 'loading' },
          ),
    ]);
  } else if (worker && status.worker?.finished_at)
    facts.push([
      _('Last check'),
      E('span', { class: 'fkp-autotune__row' }, [
        renderStatus(worker),
        timeNode(status.worker.finished_at),
      ]),
    ]);
  else if (worker) facts.push([_('Last check'), renderStatus(worker)]);
  else facts.push([_('Last check'), _('Not checked yet')]);
  if (policy.mode !== 'off' && status.next_run_at)
    facts.push([_('Next scheduled check'), formatTime(status.next_run_at)]);
  const clock = clockWarning(status.clock);
  if (clock)
    facts.push([
      _('Router clock'),
      renderStatus({ label: clock, tone: 'warning' }),
    ]);
  if (status.recovered_at)
    facts.push([
      _('Warning'),
      renderStatus({
        label: _(
          'The autotune state was damaged and has been reset; automatic changes wait for the pause after a rollback.',
        ),
        tone: 'warning',
      }),
    ]);
  const recorded = status.apply
    ? recordedApplyView(status.apply, recordedGroupTitle(status.apply))
    : null;
  if (recorded)
    facts.push([
      _('Last change'),
      recorded.attention
        ? E('div', { class: 'fkp-autotune__alert', role: 'alert' }, [
            E('strong', {}, _('Action required')),
            E('p', {}, asText(recorded.text)),
            ...(readonly && status.apply?.rollback
              ? [
                  E(
                    'p',
                    { class: 'fkp-autotune__muted' },
                    _('An administrator can roll it back.'),
                  ),
                ]
              : []),
          ])
        : renderStatus({ label: recorded.text, tone: recorded.tone }),
    ]);
  if (status.errors.length)
    facts.push([
      _('Warning'),
      renderStatus({
        label: _(
          'Some autotune settings are invalid; safe defaults are used for them.',
        ),
        tone: 'warning',
      }),
    ]);

  replace(
    'autotune-state',
    E(
      'dl',
      { class: 'fkp-autotune__facts' },
      facts.flatMap(([label, value]) => [
        E('dt', {}, asText(label)),
        E('dd', {}, asText(value)),
      ]),
    ),
  );

  replace(
    'autotune-state-actions',
    ...(readonly
      ? []
      : [
          E(
            'button',
            {
              type: 'button',
              class: 'btn cbi-button',
              disabled: locked() ? true : undefined,
              click: () => showPolicyEditor(),
            },
            _('Policy…'),
          ),
          E(
            'button',
            {
              type: 'button',
              class: 'btn cbi-button-action',
              disabled: locked() || !status.targets.length ? true : undefined,
              title: !status.targets.length
                ? _('Add a target first')
                : undefined,
              click: () => void runCheck('all'),
            },
            asText(
              runningScope === 'all' ? _('Checking…') : _('Check all now'),
            ),
          ),
          ...(status.apply?.rollback
            ? [
                E(
                  'button',
                  {
                    type: 'button',
                    class: 'btn cbi-button-negative',
                    disabled: locked() ? true : undefined,
                    click: () => void rollbackApply(),
                  },
                  asText(
                    rollingBack
                      ? _('Rolling back…')
                      : _('Roll back the last change…'),
                  ),
                ),
              ]
            : []),
        ]),
  );
}

// A running check: a bar, the target measured now and its phase, the time
// left, and every target of the run with its result as it comes.
function renderRunProgress(run: RunProgressView) {
  const icon: Record<string, string> = {
    done: '✓',
    skipped: '!',
    running: '…',
    pending: '·',
  };
  const bar = E('div', { class: 'fkp-autotune__bar' }, [
    E('div', { style: `width: ${run.percent}%` }),
  ]) as HTMLElement;
  bar.setAttribute('role', 'progressbar');
  bar.setAttribute('aria-valuemin', '0');
  bar.setAttribute('aria-valuemax', '100');
  bar.setAttribute('aria-valuenow', String(run.percent));
  return E('div', { class: 'fkp-autotune__run' }, [
    E('div', { class: 'fkp-autotune__row' }, [
      renderStatus({ label: _('Checking targets'), tone: 'loading' }),
      E('strong', {}, asText(`${run.percent}%`)),
      ...(run.remaining
        ? [
            E(
              'span',
              { class: 'fkp-autotune__muted' },
              asText(`${_('left')}: ${run.remaining}`),
            ),
          ]
        : []),
    ]),
    bar,
    E('div', {}, [
      E('strong', {}, asText(run.title)),
      ...(run.phase ? [' — ', run.phase] : []),
    ]),
    E(
      'ul',
      { class: 'fkp-autotune__run-items' },
      run.items.map((item) =>
        E(
          'li',
          {
            class: `fkp-autotune__run-item fkp-autotune__run-item--${item.state}`,
          },
          [
            E(
              'span',
              { class: 'fkp-autotune__run-icon' },
              asText(icon[item.state] ?? '·'),
            ),
            E('span', { class: 'fkp-autotune__what' }, asText(item.host)),
            renderStatus({ label: item.text, tone: item.tone }),
          ],
        ),
      ),
    ),
    E(
      'p',
      { class: 'fkp-autotune__muted' },
      _(
        'Each target is measured in isolation; production traffic is not changed. After the probes Prokop waits until their connections close, which can take a few minutes on a blocked site.',
      ),
    ),
  ]);
}

function renderProgress(progress: NonNullable<GroupCard['progress']>) {
  return E('span', { class: 'fkp-autotune__row' }, [
    E(
      'span',
      { class: 'fkp-autotune__progress' },
      Array.from({ length: progress.required }, (_unused, index) =>
        E('span', {
          class: `fkp-autotune__dot${index < progress.count ? ' fkp-autotune__dot--on' : ''}`,
        }),
      ),
    ),
    _('Confirmation %d / %d')
      .replace('%d', String(progress.count))
      .replace('%d', String(progress.required)),
  ]);
}

function renderApplyNotice(view: ApplyResultView) {
  if (!view.attention)
    return renderStatus({ label: view.text, tone: view.tone });
  return E('div', { class: 'fkp-autotune__alert', role: 'alert' }, [
    E('strong', {}, _('Action required')),
    E('p', {}, asText(view.text)),
    E(
      'button',
      {
        type: 'button',
        class: 'btn cbi-button-action',
        click: () => openProkopPage('history'),
      },
      _('Open History and recovery'),
    ),
  ]);
}

function renderGroup(card: GroupCard) {
  const readonly = isReadonlyMode();
  const facts: [string, Node | string][] = [[_('Now'), card.current]];
  if (card.recommended)
    facts.push([_('Recommended'), strategyLabel(card.recommended)]);
  if (card.confidence)
    facts.push([_('Confidence'), confidenceLabel(card.confidence)]);
  if (card.progress)
    facts.push([_('Confirmation'), renderProgress(card.progress)]);
  if (card.checkedAt) facts.push([_('Checked'), timeNode(card.checkedAt)]);
  if (card.lastApply)
    facts.push([
      _('Last change'),
      E('span', { class: 'fkp-autotune__row' }, [
        `${card.lastApply.candidate}:`,
        renderStatus(card.lastApply.outcome),
        timeNode(card.lastApply.at),
      ]),
    ]);
  if (card.observation)
    facts.push([
      _('Observation'),
      E('span', { class: 'fkp-autotune__row' }, [
        renderStatus(card.observation),
        ...(card.observation.detail ? asText(card.observation.detail) : []),
      ]),
    ]);
  for (const cooldown of card.cooldowns)
    facts.push([
      _('Pause'),
      _('%s is not applied again before %t')
        .replace('%s', cooldown.candidate)
        .replace('%t', formatTime(cooldown.until)),
    ]);
  facts.push([_('Targets'), card.targets.join(', ') || '—']);

  return E('li', { class: 'fkp-autotune__group' }, [
    E('div', { class: 'fkp-autotune__row' }, [
      E(
        'span',
        { class: 'fkp-autotune__name' },
        asText(`${card.title} · ${_('Zapret rule')}`),
      ),
      renderStatus(card.badge),
    ]),
    E(
      'dl',
      { class: 'fkp-autotune__facts' },
      facts.flatMap(([label, value]) => [
        E('dt', {}, asText(label)),
        E('dd', {}, asText(value)),
      ]),
    ),
    ...card.explanation.map((text) =>
      E('p', { class: 'fkp-autotune__text' }, asText(text)),
    ),
    ...(card.manualHint
      ? [
          E(
            'p',
            { class: 'fkp-autotune__muted' },
            _(
              'Autotune is off. To apply the recommendation, switch to "Recommendations only" and apply it here, or to "Automatic".',
            ),
          ),
        ]
      : []),
    ...(applying?.group === card.id
      ? [
          renderStatus({
            label: applyPhaseLabel(applying.progress),
            tone: 'loading',
          }),
        ]
      : []),
    ...(applyNotice?.group === card.id
      ? [renderApplyNotice(applyNotice.view)]
      : []),
    ...(readonly
      ? []
      : [
          E('div', { class: 'fkp-actions' }, [
            ...(card.applyCandidate
              ? [
                  E(
                    'button',
                    {
                      type: 'button',
                      class: 'btn cbi-button-action',
                      disabled: locked() ? true : undefined,
                      click: () => void applyGroup(card),
                    },
                    asText(
                      _('Apply %s').replace(
                        '%s',
                        strategyLabel(card.applyCandidate),
                      ),
                    ),
                  ),
                ]
              : []),
            E(
              'button',
              {
                type: 'button',
                class: 'btn cbi-button',
                disabled: locked() ? true : undefined,
                click: () => void runCheck(card.id),
              },
              asText(
                runningScope === card.id ? _('Checking…') : _('Check now'),
              ),
            ),
            E(
              'button',
              {
                type: 'button',
                class: 'btn cbi-button',
                click: () => openProkopPage('rules'),
              },
              _('Open rules'),
            ),
          ]),
        ]),
  ]);
}

function renderGroups() {
  if (!status) {
    replace(
      'autotune-groups',
      statusFailed ? renderEmptyState(_('No data')) : renderLoadingState(),
    );
    return;
  }

  const cards = groupCards(status, live);
  const notes: Node[] = [];
  if (!live && liveLoading)
    notes.push(
      E(
        'p',
        { class: 'fkp-autotune__muted' },
        _('Determining which rule routes each target…'),
      ),
    );
  if (liveFailed)
    notes.push(
      E(
        'p',
        { class: 'fkp-autotune__muted' },
        _(
          'Could not determine the current rule of each target; results of the last check are shown.',
        ),
      ),
    );

  const outside = live?.outside ?? [];
  replace(
    'autotune-groups',
    ...notes,
    cards.length
      ? E('ul', { class: 'fkp-autotune__list' }, cards.map(renderGroup))
      : renderEmptyState(
          status.targets.length
            ? live || liveFailed
              ? _('No target is routed through a Zapret DPI rule')
              : _('Loading…')
            : _('No targets yet'),
          status.targets.length
            ? undefined
            : _(
                'Add the sites that go through your DPI rules, for example youtube.com.',
              ),
        ),
    ...(outside.length
      ? [
          E('details', {}, [
            E(
              'summary',
              {},
              asText(
                _('Targets outside DPI rules (%d)').replace(
                  '%d',
                  String(outside.length),
                ),
              ),
            ),
            E(
              'ul',
              { class: 'fkp-autotune__list' },
              outside.map((item) =>
                E('li', { class: 'fkp-autotune__item' }, [
                  E('span', { class: 'fkp-autotune__what' }, [
                    E(
                      'strong',
                      {},
                      asText(
                        status?.targets.find((t) => t.id === item.id)?.rule_set
                          ? ruleListLabel(item.host, status?.lists)
                          : item.host,
                      ),
                    ),
                    ' — ',
                    outsideReasonText(item.reason),
                  ]),
                ]),
              ),
            ),
          ]),
        ]
      : []),
  );
}

function renderTargets() {
  const readonly = isReadonlyMode();
  replace(
    'autotune-target-actions',
    ...(readonly || !status
      ? []
      : [
          E(
            'button',
            {
              type: 'button',
              class: 'btn cbi-button',
              disabled: locked() ? true : undefined,
              click: () => showTargetEditor(),
            },
            _('Add target'),
          ),
        ]),
  );
  if (!status) {
    replace(
      'autotune-targets',
      statusFailed ? renderEmptyState(_('No data')) : renderLoadingState(),
    );
    return;
  }

  const byId = new Map(status.targets.map((t) => [t.id, t]));
  const rows = targetRows(status.targets, status.lists);
  // A member of a list: its domain, result and details, no actions.
  const memberItem = (row: TargetRow) => {
    const target = byId.get(row.id)!;
    return E('li', { class: 'fkp-autotune__item' }, [
      E('span', { class: 'fkp-autotune__what' }, [row.host]),
      renderStatus({ label: row.result, tone: row.tone }),
      ...(row.checkedAt ? [timeNode(row.checkedAt)] : []),
      ...(target.last && target.last.candidates.length
        ? [
            E('span', { class: 'fkp-actions' }, [
              E(
                'button',
                {
                  type: 'button',
                  class: 'btn cbi-button',
                  click: () => showCandidates(target),
                },
                _('Details'),
              ),
            ]),
          ]
        : []),
    ]);
  };
  replace(
    'autotune-targets',
    rows.length
      ? E(
          'ul',
          { class: 'fkp-autotune__list' },
          rows.map((row) => {
            const target = byId.get(row.id)!;
            return E('li', { class: 'fkp-autotune__item' }, [
              E('span', { class: 'fkp-autotune__what' }, [
                E('strong', {}, asText(row.host)),
                ...(row.resolver
                  ? [
                      ' ',
                      E(
                        'span',
                        { class: 'fkp-autotune__muted' },
                        asText(`DNS ${row.resolver}`),
                      ),
                    ]
                  : []),
              ]),
              renderStatus({ label: row.result, tone: row.tone }),
              ...(row.checkedAt ? [timeNode(row.checkedAt)] : []),
              E('span', { class: 'fkp-actions' }, [
                ...(target.last && target.last.candidates.length
                  ? [
                      E(
                        'button',
                        {
                          type: 'button',
                          class: 'btn cbi-button',
                          click: () => showCandidates(target),
                        },
                        _('Details'),
                      ),
                    ]
                  : []),
                ...(readonly
                  ? []
                  : [
                      renderOverflowMenu(_('Target actions'), [
                        {
                          label: _('Edit…'),
                          onClick: () => showTargetEditor(target),
                          disabled: locked(),
                        },
                        {
                          label: _('Remove…'),
                          onClick: () => void removeTarget(target),
                          disabled: locked(),
                          danger: true,
                        },
                      ]),
                    ]),
              ]),
              ...(row.list
                ? [
                    E('div', { class: 'fkp-autotune__members' }, [
                      ...(row.list.note
                        ? [
                            E(
                              'p',
                              { class: 'fkp-autotune__muted' },
                              asText(row.list.note),
                            ),
                          ]
                        : []),
                      ...(row.list.members.length
                        ? [
                            E(
                              'ul',
                              { class: 'fkp-autotune__list' },
                              row.list.members.map(memberItem),
                            ),
                          ]
                        : []),
                    ]),
                  ]
                : []),
            ]);
          }),
        )
      : renderEmptyState(
          _('No targets yet'),
          readonly
            ? undefined
            : _('Autotune checks only the sites listed here.'),
        ),
  );
}

function renderHistory() {
  if (!history) {
    replace(
      'autotune-history',
      historyFailed
        ? renderErrorState(_('History is unavailable'), () => void loadAll())
        : renderLoadingState(),
    );
    return;
  }
  const items = historyItems(history.events, 'autotune').slice(
    0,
    HISTORY_LIMIT,
  );
  replace(
    'autotune-history',
    items.length
      ? E(
          'ul',
          { class: 'fkp-autotune__list' },
          items.map((item) =>
            E('li', { class: 'fkp-autotune__item' }, [
              E(
                'span',
                { class: 'fkp-autotune__time', title: item.time },
                asText(item.relative),
              ),
              E('span', { class: 'fkp-autotune__what' }, asText(item.title)),
              renderStatus(item.outcome),
            ]),
          ),
        )
      : renderEmptyState(_('No autotune events yet')),
    E('div', { class: 'fkp-actions' }, [
      E(
        'button',
        {
          type: 'button',
          class: 'btn cbi-button',
          click: () => openProkopPage('history'),
        },
        _('All events'),
      ),
    ]),
  );
}

function renderAll() {
  renderState();
  renderGroups();
  renderTargets();
  renderHistory();
}

function onPageMount() {
  onPageUnmount();
  mounted = true;
  mountId += 1;
  renderAll();
  void loadAll();
  refreshTimer = setInterval(() => {
    if (busy || isPageHidden()) return;
    const plan = refreshPlan(
      Date.now(),
      statusLoadedAt,
      runningScope !== null || status?.worker?.state === 'running',
      { running: RUNNING_REFRESH_INTERVAL_MS, idle: REFRESH_INTERVAL_MS },
    );
    if (plan.status) void loadStatus(plan.history);
    if (Date.now() - liveLoadedAt > GROUPS_REFRESH_INTERVAL_MS)
      void loadGroups();
  }, RUNNING_REFRESH_INTERVAL_MS);
}

function onPageUnmount() {
  mounted = false;
  mountId += 1;
  // Followed again from the status when the page comes back.
  applying = null;
  if (refreshTimer) clearInterval(refreshTimer);
  refreshTimer = null;
}

let initialized = false;

export async function initController(): Promise<void> {
  if (initialized) return;
  initialized = true;

  onMount('autotune-status').then(() => {
    store.subscribe(
      (next: StoreType, prev: StoreType, diff: Partial<StoreType>) => {
        if (
          diff.tabService &&
          next.tabService.current !== prev.tabService.current
        ) {
          if (next.tabService.current === 'autotune') onPageMount();
          else onPageUnmount();
        }
      },
    );
    if (
      store.get().tabService.current === 'autotune' ||
      isActiveLuciTab('autotune')
    ) {
      onPageMount();
    }
  });
}
