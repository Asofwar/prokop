"use strict";
"require view";
"require fs";
"require view.prokop.main as main";
"require view.prokop.shell as shell";
"require view.prokop.recovery as recovery";
"require view.prokop.local_devices as localDevices";

const text = (v) => document.createTextNode(String(v ?? "—"));
function probes() {
  const output = E("pre", {
    role: "status",
    style: "white-space:pre-wrap;overflow-wrap:anywhere",
  });
  const host = E("input", {
    placeholder: "example.org",
    "aria-label": _("Domain"),
  });
  const source = E("input", {
    placeholder: _("Client IP (calculation only)"),
    "aria-label": _("Client IP (calculation only)"),
  });
  const nodes = E("select", { "aria-label": _("Node") });
  const button = (label, run) => {
    const b = E("button", { type: "button", class: "btn" }, [text(label)]);
    b.onclick = async () => {
      b.disabled = true;
      output.textContent = _("Checking…");
      try {
        output.textContent = await run();
      } catch (e) {
        output.textContent = e.message;
      } finally {
        b.disabled = false;
      }
    };
    return b;
  };
  async function call(...args) {
    const r = await fs.exec("/usr/bin/prokop", args);
    const data = JSON.parse(r.stdout);
    if (data.error) throw Error(data.error);
    return data;
  }
  function probe(label, p) {
    if (p.status === "unavailable") return label + " · " + _("Unavailable");
    return [
      label,
      new Date(p.at * 1000).toLocaleTimeString(),
      p.address,
      p.status,
      p.tcp == null ? null : "TCP " + (p.tcp ? "✓" : "×"),
      "TLS " + (p.tls ? "✓" : "×"),
      "HTTP " + (p.http || "—"),
      p.seconds + " s",
      p.chains
        ? "sing-box · " + p.chains.join(" → ")
        : _("Outbound not confirmed"),
    ]
      .filter(Boolean)
      .join(" · ");
  }
  return E("details", { class: "cbi-section" }, [
    E("summary", {}, [text(_("Router probes and node checks"))]),
    E("p", {}, [
      text(
        _(
          "The client IP only affects the calculation. A missing connection does not prove direct access.",
        ),
      ),
    ]),
    host,
    source,
    button(_("Check HTTPS and QUIC"), async () => {
      const r = await call(
        "route_probe",
        host.value.trim(),
        source.value.trim(),
      );
      return [
        [
          _("Calculated"),
          r.rule.value || "—",
          r.outbound.value || r.action.value || "—",
        ].join(" · "),
        "DNS · " + r.dns.kind + " · " + r.dns.address,
        probe("HTTPS", r.https),
        probe("QUIC", r.quic),
      ].join("\n");
    }),
    E("p", {}, [
      text(
        _(
          "Enable node probe and set observation URLs in the rule. Priority and URLTest continue using their own checks.",
        ),
      ),
    ]),
    button(_("Load nodes"), async () => {
      const r = await call("node_probe_list");
      nodes.replaceChildren();
      for (const p of r.probes || [])
        for (const n of p.nodes || [])
          nodes.add(
            new Option(p.section + " · " + n, JSON.stringify([p.section, n])),
          );
      return nodes.length ? "" : _("No probe nodes available");
    }),
    nodes,
    button(_("Check targets"), async () => {
      if (!nodes.value) throw Error(_("Load nodes"));
      const r = await call("node_probe_multi", ...JSON.parse(nodes.value));
      return [
        [r.mode, r.policy, r.status, r.reason].filter(Boolean).join(" · "),
        ...(r.results || []).map((t) =>
          [
            t.url,
            t.codes.join(","),
            "HTTP " + (t.http_code || "—"),
            t.status,
            t.reason,
          ]
            .filter(Boolean)
            .join(" · "),
        ),
      ].join("\n");
    }),
    output,
  ]);
}

const EntryPoint = {
  load() {
    return shell
      .detectAccess()
      .then((readonly) => shell.startPage("diagnostic").then(() => readonly));
  },

  render(readonly) {
    main.DiagnosticTab.initController({
      loadLocalDeviceChoices: localDevices.loadLocalDeviceChoices,
    });
    const page = shell.renderPage(
      _("Diagnostics"),
      main.DiagnosticTab.render(),
    );
    page.insertBefore(recovery.render(readonly !== false), page.lastChild);
    if (readonly === false) page.insertBefore(probes(), page.lastChild);
    return page;
  },

  handleSave: null,
  handleSaveApply: null,
  handleReset: null,
};

return view.extend(EntryPoint);
