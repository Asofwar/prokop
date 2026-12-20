use super::*;
use catalog::Catalog;
use providers::validation::normalize;

fn scope(profile: &[&str]) -> &'static str {
    let (mut tcp, mut udp, mut other) = (None, false, false);
    for word in profile {
        if matches!(
            *word,
            "--filter-tcp" | "--filter-udp" | "--filter-l3" | "--filter-l7"
        ) {
            return "unparsed";
        }
        if let Some(v) = word.strip_prefix("--filter-tcp=") {
            tcp = Some(v)
        }
        if word.starts_with("--filter-udp=") {
            udp = true
        }
        if word.starts_with("--filter-l3=") || word.starts_with("--filter-l7=") {
            other = true
        }
    }
    let Some(port) = tcp else {
        return if udp && !other { "no" } else { "shared" };
    };
    let matched = port.split(',').any(|part| {
        let (lo, hi) = part.split_once('-').unwrap_or((part, part));
        decimal(lo).is_some_and(|n| n <= 443) && decimal(hi).is_some_and(|n| n >= 443)
    });
    if !matched {
        "no"
    } else if port == "443" && !other {
        "exact"
    } else {
        "shared"
    }
}
fn selection(s: &str) -> bool {
    ["--filter-", "--hostlist", "--ipset"]
        .iter()
        .any(|prefix| s.starts_with(prefix))
}
pub(in crate::router) fn splice(current: &str, candidate: &str) -> Value {
    let candidate = candidate.split_ascii_whitespace().collect::<Vec<_>>();
    if candidate.contains(&"--new") || scope(&candidate) != "exact" {
        return json!({"error":"candidate_not_tcp443"});
    }
    let current = current.split_ascii_whitespace().collect::<Vec<_>>();
    if current.is_empty() {
        return json!({"error":"strategy_empty"});
    }
    let profiles = current.split(|s| *s == "--new").collect::<Vec<_>>();
    for (i, profile) in profiles.iter().enumerate() {
        match scope(profile) {
            "unparsed" => return json!({"error":"strategy_unparsed"}),
            "shared" => return json!({"error":"tcp443_profile_shared"}),
            "exact" => {
                let after = profile
                    .iter()
                    .filter(|v| selection(v))
                    .chain(candidate.iter().filter(|v| !selection(v)))
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut all = profiles.iter().map(|v| v.join(" ")).collect::<Vec<_>>();
                let before = std::mem::replace(&mut all[i], after.clone());
                return json!({"opt":all.join(" --new "),"profile":i,"before":before,"after":after});
            }
            _ => (),
        }
    }
    json!({"error":"no_tcp443_profile"})
}
fn singbox(s: &Value) -> String {
    let mut parts = vec![];
    let fragment = s.s("singbox_dpi_fragment");
    if !matches!(fragment.trim(), "" | "off") {
        parts.push(fragment.trim().into())
    }
    if !s.s("singbox_dpi_spoof_sni").trim().is_empty() {
        let raw = s.s("singbox_dpi_spoof_method");
        let method = match raw.trim() {
            "" => "wrong-sequence",
            v => v,
        };
        parts.push(format!("spoof:{method}"))
    }
    parts.join("+")
}
impl Catalog {
    fn label(&self, s: &Value, action: &str) -> Option<String> {
        let (option, default) = match action {
            "singbox_dpi" => return Some(singbox(s)),
            "zapret" => ("nfqws_opt", "ZAPRET_DEFAULT_NFQWS_OPT"),
            "zapret2" => ("nfqws2_opt", "ZAPRET2_DEFAULT_NFQWS2_OPT"),
            "byedpi" => ("byedpi_cmd_opts", "BYEDPI_DEFAULT_CMD_OPTS"),
            _ => return None,
        };
        let raw = normalize(&s.s(option), "");
        let base = self.constants.s(default);
        if raw.is_empty()
            || raw == normalize(&base, "")
            || action == "zapret"
                && raw == normalize(&self.constants.s("ZAPRET_LEGACY_DEFAULT_NFQWS_OPT"), "")
        {
            return Some("default".into());
        }
        for e in self
            .entries
            .iter()
            .filter(|v| v["provider"] == action && v["nfqws_opt"] != "")
        {
            let opt = e.s("nfqws_opt");
            if raw == normalize(&opt, "") || action == "zapret" && splice(&base, &opt)["opt"] == raw
            {
                return Some(e.s("id"));
            }
        }
        Some(String::new())
    }
    pub fn view(&self, s: &Value) -> Option<Value> {
        let action = s.s("action");
        let label = self.label(s, &action)?;
        Some(
            json!({"dpi_provider":action,"dpi_strategy":label,"dpi_strategy_custom":action!="singbox_dpi"&&label.is_empty()}),
        )
    }
}
