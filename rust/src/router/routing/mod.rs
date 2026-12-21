//! Read-only route attribution shared by diagnostics and autotune.
//! Unknown matchers never fall through to a later rule as a guessed answer.
use super::*;
use autotune::catalog::Catalog;
pub(super) mod config;
mod lists;
mod matcher;
#[cfg(feature = "test-fixtures")]
pub(super) use matcher::rule_fixture;

pub(super) fn list(v: &Value) -> &[Value] {
    if v.is_null() {
        &[]
    } else {
        v.as_array()
            .map_or_else(|| std::slice::from_ref(v), Vec::as_slice)
    }
}
pub(super) fn fakeip(ip: &str) -> bool {
    ip.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| matches!(ip.octets(), [198, 18 | 19, ..]))
}
#[derive(Clone)]
pub(super) struct Target {
    pub host: String,
    pub ip: String,
    pub fakeip: bool,
    pub network: String,
    pub port: u64,
    pub source: String,
    pub assume: bool,
}
impl Target {
    pub fn tls(host: &str, ip: &str) -> Self {
        Self {
            host: host.to_ascii_lowercase(),
            ip: ip.into(),
            fakeip: fakeip(ip),
            network: "tcp".into(),
            port: 443,
            source: String::new(),
            assume: false,
        }
    }
}
#[derive(Default)]
pub(super) struct Resolver {
    lists: lists::Lists,
}
impl Resolver {
    pub fn limit(&mut self, seconds: u64) {
        self.lists.limit(seconds)
    }
    pub fn resolve(
        &mut self,
        c: &Value,
        sections: &[Value],
        t: &Target,
        catalog: &Catalog,
    ) -> Value {
        let mut route = matcher::owner(c, t, &mut self.lists);
        let mut source = None;
        if t.assume && route["reason"] == "source_scoped_rule" {
            source = route
                .items("sources")
                .iter()
                .filter_map(|v| v.as_str()?.split('/').next())
                .find(|s| s.parse::<std::net::Ipv4Addr>().is_ok())
                .map(String::from);
            if let Some(addr) = &source {
                route = matcher::owner(
                    c,
                    &Target {
                        source: addr.clone(),
                        ..t.clone()
                    },
                    &mut self.lists,
                )
            }
        }
        let mut r = json!({"status":"decided","reason":null,"route":null,"route_rule":route["rule"],"kind":null,"section":null,
            "label":null,"action":null,"outbound":null,"dpi":null,"zapret":null,"scope":null,"provenance":"simulated","source_scope":null});
        if route["decided"] != true {
            let reason = route.s("reason");
            let status = match reason.as_str() {
                "singbox_config_unavailable" => "unavailable",
                "logical_rule" | "protocol_matcher" => "unsupported",
                s if s.starts_with("unknown_rule_field:") => "unsupported",
                _ => "undecidable",
            };
            r["status"] = status.into();
            r["reason"] = reason.into();
            r["provenance"] = "unknown".into();
            return r;
        }
        r["route"] = route["kind"].clone();
        let tag = route.s("outbound");
        if !tag.is_empty() {
            r["outbound"] = tag.as_str().into()
        }
        if route["source_scoped"] == true {
            r["source_scope"] =
                json!({"source":source.as_ref().unwrap_or(&t.source),"assumed":source.is_some()});
        }
        if route["kind"] == "outbound" {
            r["zapret"] = config::zapret(c, sections, &tag, &catalog.constants)
        }
        let basic = if route["kind"] == "reject" {
            Some("block")
        } else if tag == "bypass-out" {
            Some("bypass")
        } else if route["kind"] == "final" && matches!(tag.as_str(), "" | "direct-out") {
            Some("direct")
        } else {
            None
        };
        if let Some(kind) = basic {
            r["kind"] = kind.into();
            r["action"] = kind.into();
            return r;
        }
        let Some(section) = config::section_for(sections, &tag) else {
            if tag == "direct-out" {
                r["kind"] = "direct".into();
                r["action"] = "direct".into()
            } else {
                r["kind"] = "outbound".into()
            }
            return r;
        };
        let name = section.s("name");
        let options = &section["options"];
        let action = options.s("action");
        let label = options.s("label");
        r["kind"] = "rule".into();
        r["section"] = name.as_str().into();
        r["label"] = if label.is_empty() {
            name.as_str()
        } else {
            &label
        }
        .into();
        r["action"] = if connection(&action) {
            "connection"
        } else {
            &action
        }
        .into();
        r["scope"] = json!({"rule":name,"matchers":config::scope(section)});
        if let Some(v) = catalog.view(options) {
            r["dpi"] = json!({"provider":v["dpi_provider"],"strategy":v["dpi_strategy"],"custom":v["dpi_strategy_custom"]})
        }
        r
    }
}
