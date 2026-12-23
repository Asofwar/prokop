"use strict";
"require baseclass";
"require fs";

// Render only local labels and numeric times, never raw RPC or daemon output.
const labels = {
  sing_box: _("sing-box"),
  dns_monitor: _("DNS monitoring"),
  dns_config: _("DNS forwarding"),
  priority: _("Priority"),
  dns: _("DNS"),
  bootstrap: _("Bootstrap DNS"),
  healthy: _("Check passed"),
  missing: _("Process missing"),
  drift: _("DNS settings differ from the managed configuration."),
  wait_for_core: _("Check sing-box first."),
  updating: _(
    "An update or maintenance operation is in progress. Wait for it to finish.",
  ),
  restoring: _("Configuration restore is in progress. Wait for it to finish."),
  busy: _("An operation is in progress. Wait for it to finish."),
  stopped: _(
    "Prokop was stopped manually. Start it from Overview when needed.",
  ),
  inactive: _("Prokop is inactive. Check its status on Overview."),
  unknown: _("State unconfirmed. Check the service log."),
  unmanaged: _("Outside Prokop control. Check the service settings."),
  not_needed: _("No matching DNS pool to monitor."),
  pending_changes: _("Apply or discard pending DHCP changes first."),
  rate_limit: _("Hourly attempt limit reached."),
  cooldown: _("Waiting before the next attempt."),
  changed: _("The service state or configuration changed. Check again."),
  disabled: _("Self-Heal is disabled for this action."),
  confirmation_required: _("Confirm the DNS change first."),
  checking: _("Verification incomplete"),
  recovered: _("The follow-up check passed."),
  still_down: _(
    "The command finished, but the check is still failing. Check the service log.",
  ),
  start_failed: _("Start failed. Check the service log."),
  invalid_config: _(
    "Invalid sing-box configuration. Check the configuration and logs.",
  ),
  rolled_back: _("The check failed. Previous DNS settings restored."),
  repair_failed: _(
    "Could not verify the repair. Check the configuration and logs before retrying.",
  ),
  failover: _("Switched after a failure"),
  recovery: _("Returned to a higher priority"),
  faster: _("Switched to a faster node"),
  app_degraded: _("Switched after an application check failed"),
};
const hints = {
  sing_box: _(
    "Check the configuration and start sing-box. New connections may be interrupted during startup.",
  ),
  dns_monitor: _(
    "Resume checks without resetting the active DNS server. Normal failover may then switch DNS.",
  ),
  dns_config: _(
    "Restore managed settings and restart dnsmasq. DNS requests may briefly fail.",
  ),
};
const text = (s) => document.createTextNode(s);
const label = (k) =>
  Object.prototype.hasOwnProperty.call(labels, k) ? labels[k] : labels.unknown;
const line = (...values) => values.filter(Boolean).join(" · ");
const mode = (automatic) => (automatic ? _("Self-Heal") : _("Manual"));
const note = (s) => E("div", { class: "fkp-diag-hint" }, [text(s)]);
function describe(e) {
  return line(
    new Date(e.at * 1000).toLocaleString(),
    label(e.action),
    typeof e.automatic === "boolean" ? mode(e.automatic) : null,
    label(e.result),
  );
}

async function call(path, args) {
  const result = await fs.exec(path, args);
  if (result.code) throw Error();
  return JSON.parse(result.stdout);
}
async function health() {
  const state = (await call("/usr/libexec/prokop-ro", ["get_health_status"]))
    .self_heal;
  if (!Object.keys(hints).every((k) => state?.checks?.[k])) throw Error();
  return state;
}

function render(readonly) {
  const refresh = E("button", { type: "button", class: "btn" }, [
    text(_("Refresh")),
  ]);
  const feedback = E("div", { role: "status", "aria-live": "polite" });
  const content = E("div");
  const panel = E(
    "section",
    {
      class: "fkp-diag-card",
      style: "margin-bottom:12px;overflow-wrap:anywhere",
      "aria-labelledby": "prokop-recovery-title",
    },
    [
      E("div", { class: "fkp-diag-card__head" }, [
        E(
          "h3",
          { id: "prokop-recovery-title", class: "fkp-diag-card__title" },
          [text(_("Service recovery"))],
        ),
        refresh,
      ]),
      feedback,
      content,
    ],
  );
  let busy = false,
    timer;
  let buttons = [];
  function draw(state) {
    const checks = state.checks;
    const automatic = Object.values(checks).some((c) => c.automatic);
    const nodes = [
      note(
        automatic
          ? _(
              "Self-Heal is active for the selected checks. DNS settings always require confirmation.",
            )
          : _(
              "Observation only. Enable individual Self-Heal actions in Settings under Service.",
            ),
      ),
    ];
    buttons = [];
    const common = checks.sing_box.reason;
    const blocked =
      [
        "updating",
        "restoring",
        "busy",
        "stopped",
        "inactive",
        "unknown",
      ].includes(common) &&
      Object.values(checks).every((c) => c.reason === common && !c.available);
    if (blocked) nodes.push(E("p", {}, [text(label(common))]));
    for (const id of blocked ? [] : Object.keys(hints)) {
      const check = checks[id];
      const description = E("div", { style: "flex:1 1 16rem;min-width:0" }, [
        E("strong", {}, [text(label(id))]),
        text(
          " · " +
            line(label(check.condition), check.automatic && _("Self-Heal")),
        ),
      ]);
      if (["missing", "drift"].includes(check.condition))
        description.appendChild(note(hints[id]));
      if (check.retry_after > 0) {
        const next = new Date(
          Date.now() + check.retry_after * 1000,
        ).toLocaleTimeString();
        description.appendChild(
          note(
            line(
              label(check.reason),
              _("Next attempt after") + " " + next,
              check.retry_after + " " + _("seconds"),
            ),
          ),
        );
      }
      if (check.last)
        description.appendChild(
          note(line(_("Last attempt"), describe(check.last))),
        );
      const row = E("div", {
        style:
          "display:flex;align-items:center;flex-wrap:wrap;gap:.5rem;padding:.5rem 0",
      });
      row.appendChild(description);
      if (!readonly && check.available === true) {
        const btn = E(
          "button",
          {
            type: "button",
            class: "btn cbi-button-action",
            "aria-label": line(_("Repair"), label(id)),
          },
          [text(_("Repair"))],
        );
        btn.onclick = () => update(id);
        buttons.push(btn);
        row.appendChild(btn);
      }
      nodes.push(row);
    }
    const switches = state.switches || [];
    const entries = [...switches, ...(state.events || [])].sort(
      (a, b) => b.at - a.at,
    );
    for (const event of switches)
      nodes.push(note(line(_("Last switch"), describe(event))));
    if (entries.length)
      nodes.push(
        E("details", {}, [
          E("summary", {}, [text(_("Recent repairs and switches in RAM"))]),
          E(
            "ul",
            {},
            entries.map((e) => E("li", {}, [text(describe(e))])),
          ),
        ]),
      );
    nodes.push(
      note(
        _(
          "Up to three attempts per action per hour. DNS and Priority switching use their own rules.",
        ),
      ),
    );
    content.replaceChildren(...nodes);
    // Refresh only while an automatic operation or a temporary guard can
    // change the available actions. Do not poll a detached view.
    const delays = Object.values(checks)
      .map((c) => c.retry_after)
      .filter((n) => n > 0);
    const pending = Object.values(checks).some(
      (c) =>
        ["updating", "restoring", "busy"].includes(c.reason) ||
        (c.automatic && c.available),
    );
    if (pending || delays.length)
      timer = window.setTimeout(
        () => {
          if (panel.isConnected) update();
        },
        1000 * Math.min(pending ? 10 : 60, ...delays),
      );
  }
  async function update(id) {
    if (busy || (id && readonly)) return;
    if (
      id === "dns_config" &&
      !window.confirm(
        _(
          "Restore DNS settings and restart dnsmasq? Prokop keeps a backup in RAM and rolls back on failure if nobody else edited the file. DNS may be briefly unavailable.",
        ),
      )
    )
      return;
    busy = true;
    window.clearTimeout(timer);
    refresh.disabled = true;
    for (const button of buttons) button.disabled = true;
    feedback.textContent = _("Checking…");
    let message = "";
    try {
      let state = await health();
      if (id) {
        if (!state.checks[id].available) {
          message = line(
            label(id),
            _("Skipped"),
            label(state.checks[id].reason),
          );
        } else {
          const args = ["health_repair", id];
          if (id === "dns_config") args.push("confirm");
          try {
            const result = await call("/usr/bin/prokop", args);
            message = line(
              label(id),
              result.status === "skipped" && _("Skipped"),
              label(result.reason),
            );
          } catch {
            message = _(
              "Repair result unavailable. Check the current status before retrying.",
            );
          }
          state = await health();
        }
      }
      draw(state);
      feedback.textContent = message;
    } catch {
      content.replaceChildren();
      feedback.textContent = line(
        message,
        _("Health data unavailable. Refresh to check again."),
      );
    } finally {
      busy = false;
      refresh.disabled = false;
    }
  }
  refresh.onclick = () => update();
  update();
  return panel;
}
return baseclass.extend({ render });
