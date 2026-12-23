"use strict";
"require view";
"require form";
"require fs";
"require uci";
"require view.prokop.main as main";
"require view.prokop.shell as shell";
"require view.prokop.configform as configform";

function text(value) {
  return document.createTextNode(String(value == null ? "" : value));
}
// The backend answers with reason codes; the page shows them in words.
function reasonText(code) {
  const reasons = {
    concurrent_change: _(
      "A changed setting was edited again. Resolve the conflict before restoring.",
    ),
    preview_expired: _("Configuration changed. Preview again."),
    pending_changes: _("Apply pending changes or wait for tuning to finish."),
    group_unavailable: _(
      "The selected group is missing or permits a direct fallback.",
    ),
    protected_rule: _("This change conflicts with a kill-switch."),
    management_unavailable: _("The router management service is unavailable."),
    no_change: _("No changes"),
    missing_or_duplicate_rule: _("Missing or duplicate rule"),
    name_or_limit: _("Name already used or scenario limit reached"),
    invalid_input: _("Invalid value"),
    probe_busy: _("A check is already running."),
    probe_ports_unavailable: _(
      "Local ports 4590 and 4591 are in use; the check cannot start.",
    ),
    runtime_config_unavailable: _(
      "The running configuration is unavailable. Start Prokop first.",
    ),
    invalid_bootstrap_resolver: _(
      "The first bootstrap DNS server must be an IP address.",
    ),
    probe_config_failed: _(
      "The selected connection cannot be checked separately.",
    ),
    probe_config_unsupported: _(
      "The installed sing-box rejected the check configuration.",
    ),
    probe_start_failed: _("The check could not start."),
    probe_not_ready: _("The check could not start."),
    probe_failed: _("The check failed."),
    storage_unavailable: _("Temporary storage is unavailable."),
    result_write_failed: _("Temporary storage is unavailable."),
    profile_storage_unavailable: _("Profile storage is unavailable."),
    profile_operation_busy: _(
      "Another profile operation is running. Try again in a moment.",
    ),
    invalid_profile_index: _("The profile list is damaged."),
    invalid_profile_name: _("Enter a profile name of up to 64 characters."),
    profile_name_exists: _("A profile with this name already exists."),
    profile_not_found: _("Profile not found."),
    profile_index_write_failed: _("The profile list could not be saved."),
    profile_index_write_failed_snapshot_preserved: _(
      "The profile list could not be saved; the snapshot is kept in History.",
    ),
    profile_operation_failed: _("Operation failed"),
    snapshot_operation_failed: _("Operation failed"),
    snapshot_operation_in_progress: _(
      "Another snapshot operation is already in progress. Try again in a moment.",
    ),
    manual_limit_reached: _(
      "The limit of manual snapshots is reached. Delete one in History first.",
    ),
  };
  return reasons[code] || `${_("Operation failed")} (${code})`;
}
async function command(args) {
  const result = await fs.exec("/usr/bin/prokop", args);
  let data;
  try {
    data = JSON.parse(result.stdout);
  } catch {
    throw new Error(_("Operation failed"));
  }
  if (result.code !== 0 || data.success === false) {
    const code = data.reason || data.error || data.status;
    throw new Error(code ? reasonText(String(code)) : _("Operation failed"));
  }
  return data;
}
function button(label, status, action) {
  const node = E("button", { class: "btn", type: "button" }, [text(label)]);
  node.onclick = async () => {
    node.disabled = true;
    status.textContent = _("Working…");
    try {
      await action();
      if (status.textContent === _("Working…")) status.textContent = "";
    } catch (error) {
      status.textContent = String(error.message || error);
    } finally {
      node.disabled = false;
    }
  };
  return node;
}
function widget(section, name, title, render) {
  const option = section.option(form.DummyValue, name, title);
  option.renderWidget = render;
}
const EntryPoint = view.extend({
  load() {
    return shell.startPage(null);
  },
  render() {
    const map = configform.createMap(
      _("Experiments"),
      _(
        "Optional features from community forks. Connectivity recommendations need your review before they change routing.",
      ),
    );
    const section = map.section(form.NamedSection, "settings", "settings");
    widget(section, "_priority_health", _("Node health"), () => {
      const status = E("div");
      const refresh = async () => {
        const data = await command(["priority_health"]);
        if (!data.available) {
          status.textContent = _(
            "Priority health is unavailable or stale. Start a Priority group to collect it.",
          );
          return;
        }
        const payloadText = {
          passed: _("Healthy"),
          failed: _("Error"),
          pending: _("Checking now"),
          disabled: _("Not checked"),
        };
        const reasons = {
          handshake_failed: _("The node did not answer the delay check"),
          initial: _("First selection"),
          minimum_hold: _("Minimum hold time"),
          switch_limit: _("Hourly limit reached"),
          no_verified_alternative: _("No verified replacement"),
          transport_failed: _("Server unavailable"),
          transport_fallback: _("Available fallback"),
          higher_priority: _("Higher priority"),
          faster: _("Lower latency"),
          app_degraded: _("Application check failed"),
          failure: _("Application check failed"),
          success: _("Healthy"),
          inconclusive: _("Unknown result"),
          size_limit: _("Download limit reached"),
          target_unavailable: _("Target unavailable"),
          http_status: _("Unexpected HTTP status"),
          short_body: _("Insufficient data"),
          transfer_failed: _("Transfer interrupted"),
          app_check_failed: _("Application check failed"),
          payload_failed: _("The node did not pass the payload download"),
        };
        const rows = [];
        for (const [group, state] of Object.entries(data.groups || {})) {
          const pending = state.recovery;
          const waiting =
            pending?.reason === "awaiting_recovery"
              ? _("Waiting for recovery (%d/%d)").format(
                  pending.successes,
                  pending.threshold,
                )
              : "";
          for (const [tag, node] of Object.entries(state.nodes || {}))
            rows.push(
              E("tr", {}, [
                E("td", {}, [text(group)]),
                E("td", {}, [text(tag)]),
                E("td", {}, [
                  text(
                    state.active === tag
                      ? [
                          _("Selected node"),
                          reasons[state.choice] || state.choice,
                          reasons[state.retained] || state.retained,
                        ]
                          .filter(Boolean)
                          .join(" · ")
                      : "",
                  ),
                ]),
                E("td", {}, [text(node.handshake ? _("Healthy") : _("Error"))]),
                E("td", {}, [
                  text(payloadText[node.payload] || _("Not checked")),
                ]),
                E("td", {}, [
                  text(
                    node.handshake && Number(node.delay) > 0
                      ? _("%d ms").format(Number(node.delay))
                      : "",
                  ),
                ]),
                E("td", {}, [
                  text(
                    node.app_check
                      ? [
                          reasons[node.app_check] || node.app_check,
                          reasons[node.app_check_reason] ||
                            node.app_check_reason,
                          node.app_checked_at &&
                            new Date(
                              node.app_checked_at * 1000,
                            ).toLocaleString(),
                          node.app_bytes != null && node.app_bytes + " B",
                          node.app_seconds != null && node.app_seconds + " s",
                          node.app_failures != null &&
                            _("Failures: %d").format(node.app_failures),
                          node.app_quarantine_until_uptime > data.uptime &&
                            _("Quarantine: %d s").format(
                              node.app_quarantine_until_uptime - data.uptime,
                            ),
                        ]
                          .filter(Boolean)
                          .join(" · ")
                      : "—",
                  ),
                ]),
                E("td", {}, [
                  text(
                    pending?.candidate === tag && waiting
                      ? waiting
                      : reasons[node.reason] || node.reason || "",
                  ),
                ]),
              ]),
            );
        }
        status.replaceChildren(
          E("table", { class: "table" }, [
            E("tr", {}, [
              E("th", {}, _("Group")),
              E("th", {}, _("Node")),
              E("th", {}, _("Selection")),
              E("th", {}, _("Delay check")),
              E("th", {}, _("Payload download")),
              E("th", {}, _("Delay")),
              E("th", {}, _("Application check of servers")),
              E("th", {}, _("Reason")),
            ]),
            ...rows,
          ]),
        );
      };
      return E("div", {}, [
        button(_("Refresh health"), status, refresh),
        status,
      ]);
    });
    widget(section, "_smart_detect", _("Smart Detect"), () => {
      const host = E("input", {
        type: "text",
        placeholder: "example.com",
        maxlength: 253,
      });
      const target = E(
        "select",
        {},
        uci
          .sections("prokop", "section")
          .filter(
            (s) =>
              ["connection", "proxy", "vpn", "outbound"].includes(s.action) &&
              s.enabled !== "0",
          )
          .map((s) =>
            E("option", { value: s[".name"] }, [text(s.label || s[".name"])]),
          ),
      );
      const status = E("div");
      const suggestions = E("div");
      const discover = button(
        _("Find domains in recent error logs"),
        status,
        async () => {
          const data = await command(["smart_detect_status"]);
          suggestions.replaceChildren(
            ...data.candidates.map((domain) => {
              const node = E("button", { type: "button", class: "btn" }, [
                text(domain),
              ]);
              node.onclick = () => {
                host.value = domain;
              };
              return node;
            }),
          );
          status.textContent = data.candidates.length
            ? _("Select an observed domain, then compare paths.")
            : _("No domain candidates in recent error logs.");
        },
      );
      const check = button(_("Compare direct and proxy"), status, async () => {
        const data = await command([
          "smart_detect_run",
          host.value.trim(),
          target.value + "-out",
        ]);
        const record = data.recommendation;
        const verdicts = {
          candidate: _(
            "The direct connection fails while the selected connection works.",
          ),
          direct_works: _(
            "The direct connection works; no change is recommended.",
          ),
          dns_failed: _(
            "The domain could not be resolved; the result is inconclusive.",
          ),
          inconclusive: _("The result is inconclusive."),
          proxy_failed: _(
            "The selected connection does not work for this domain either; no change is recommended.",
          ),
        };
        let summary =
          verdicts[record.verdict] || _("The result is inconclusive.");
        if (record.verdict === "candidate")
          summary +=
            " " +
            (record.confirmed
              ? _("Confirmed by two checks.")
              : _("Repeat the check in two minutes to confirm."));
        status.replaceChildren(
          E("p", {}, [text(`${record.host}: ${summary}`)]),
        );
        if (record.confirmed)
          status.appendChild(
            button(_("Add domain to pending changes"), status, async () => {
              const sid = record.target.slice(0, -4);
              if (!uci.get("prokop", sid))
                throw new Error(_("The connection section no longer exists"));
              const existing = uci.get("prokop", sid, "domain_suffix");
              const domains = Array.isArray(existing)
                ? existing.slice()
                : existing
                  ? [existing]
                  : [];
              if (!domains.includes(record.host)) domains.push(record.host);
              uci.set("prokop", sid, "domain_suffix", domains);
              status.textContent = _(
                "Domain added to pending changes. Save & Apply to validate routing and create a rollback snapshot.",
              );
            }),
          );
      });
      return E("div", {}, [
        E(
          "p",
          {},
          _(
            "Enter a domain observed to fail. A recommendation requires two checks at least two minutes apart: direct transport fails while HTTPS through the chosen proxy succeeds. DNS and certificate errors remain inconclusive.",
          ),
        ),
        discover,
        suggestions,
        host,
        target,
        check,
        status,
      ]);
    });
    widget(section, "_profiles", _("Configuration profiles"), () => {
      const name = E("input", {
        type: "text",
        maxlength: 64,
        placeholder: _("Profile name"),
      });
      const select = E("select");
      const status = E("div");
      const refresh = async () => {
        const data = await command(["profiles_list"]);
        select.replaceChildren(
          ...data.profiles.map((p) =>
            E("option", { value: p.name }, [text(p.name)]),
          ),
        );
        status.textContent = _(
          "Profiles use manual snapshots. Removing a name keeps its snapshot in History.",
        );
      };
      return E("div", {}, [
        name,
        button(_("Save current configuration"), status, async () => {
          await command(["profile_save", name.value.trim()]);
          await refresh();
        }),
        select,
        button(_("Refresh profiles"), status, refresh),
        button(_("Compare profile"), status, async () => {
          const data = await command(["profile_diff", select.value]);
          const show = (value) =>
            value == null
              ? _("(not set)")
              : Array.isArray(value)
                ? value.join(", ")
                : String(value);
          const lines = [];
          for (const change of data.changes || []) {
            if (change.truncated)
              lines.push(
                _("… and more changes, %d in total").format(change.total),
              );
            else
              lines.push(
                `${change.section}.${change.option}: ${show(change.before)} → ${show(change.after)}`,
              );
          }
          status.replaceChildren(
            E("p", {}, [
              text(
                lines.length
                  ? _("Profile value → current value")
                  : _("The profile matches the current configuration."),
              ),
            ]),
            E("pre", {}, [text(lines.join("\n"))]),
          );
        }),
        button(_("Activate profile"), status, async () => {
          const data = await command(["profile_activate", select.value]);
          if (
            data.status !== "success" &&
            data.status !== "restored_not_started"
          )
            throw new Error(reasonText(String(data.reason || data.status)));
          window.location.reload();
        }),
        button(_("Remove profile name"), status, async () => {
          await command(["profile_remove", select.value]);
          await refresh();
        }),
        status,
      ]);
    });
    widget(section, "_scenarios", _("Rule scenarios"), () => {
      const box = E("div"),
        status = E("div", { role: "status" });
      const call = (action, name = "", params = {}) =>
        command(["scenario", action, name, JSON.stringify(params)]);
      const option = (value, label) => E("option", { value }, [text(label)]);
      const refresh = async () => {
        const data = await call("list");
        box.replaceChildren();
        if (data.active) {
          const a = data.active;
          box.append(
            E("strong", {}, [text(a.name)]),
            text(
              a.until ? " · " + new Date(a.until * 1000).toLocaleString() : "",
            ),
            button(_("Restore changed options"), status, async () => {
              await call("return");
              window.location.reload();
            }),
          );
          return;
        }
        const name = E("input", {
          maxlength: 64,
          placeholder: _("Scenario name"),
          "aria-label": _("Scenario name"),
        });
        const form = E("details", {}, [
          E("summary", {}, [text(_("New scenario"))]),
          name,
        ]);
        const entries = [];
        for (const [id, r] of Object.entries(data.rules)) {
          const enabled = E("select", { "aria-label": r.label }, [
            option("", _("Keep state")),
            option("1", _("Enable")),
            option("0", _("Disable")),
          ]);
          enabled.disabled = r.protected || r.unsafe;
          const group = E(
            "select",
            { "aria-label": r.label + " · " + _("Group") },
            [option("", _("Keep group")), ...r.groups.map((g) => option(g, g))],
          );
          const row = E(
            "div",
            {
              style:
                "display:flex;gap:.5em;flex-wrap:wrap;margin:.5em 0;align-items:center",
            },
            [E("span", { style: "min-width:10em" }, [text(r.label)]), enabled],
          );
          if (r.groups.length) row.append(group);
          form.append(row);
          entries.push(() => ({
            id,
            action: r.action,
            options: {
              ...(enabled.value ? { enabled: enabled.value } : {}),
              ...(group.value ? { scenario_group: group.value } : {}),
            },
          }));
        }
        form.append(
          button(_("Save scenario"), status, async () => {
            await call(
              "save",
              name.value.trim(),
              entries
                .map((f) => f())
                .filter((e) => Object.keys(e.options).length),
            );
            await refresh();
          }),
        );
        box.append(form);
        if (!Object.keys(data.saved).length) return;
        const pick = E(
          "select",
          { "aria-label": _("Scenario name") },
          Object.keys(data.saved).map((n) => option(n, n)),
        );
        const duration = E("select", { "aria-label": _("Automatic return") }, [
          option("300", "5 min"),
          option("900", "15 min"),
          option("3600", "60 min"),
          option("0", _("Manual return")),
        ]);
        const preview = E("div");
        pick.onchange = () => preview.replaceChildren();
        box.append(
          pick,
          duration,
          button(_("Preview changes"), status, async () => {
            const selected = pick.value;
            preview.replaceChildren();
            const p = await call("preview", selected);
            if (selected !== pick.value) return;
            const lines = p.changes.flatMap((r) =>
              Object.entries(r.after).map(([k, v]) =>
                [r.id, k, r.before[k] ?? _("Default"), "→", v].join(" "),
              ),
            );
            preview.append(
              E("pre", { style: "white-space:pre-wrap" }, [
                text(lines.join("\n")),
              ]),
              button(_("Apply scenario"), status, async () => {
                await call("apply", selected, {
                  hash: p.hash,
                  changes: p.changes,
                  seconds: Number(duration.value),
                });
                window.location.reload();
              }),
            );
          }),
          button(_("Delete scenario"), status, async () => {
            await call("remove", pick.value);
            await refresh();
          }),
          preview,
        );
      };
      refresh().catch((e) => {
        status.textContent = e.message;
      });
      return E("div", {}, [box, status]);
    });
    return map.render();
  },
  handleSaveApply: configform.handleSaveApply,
});

return EntryPoint;
