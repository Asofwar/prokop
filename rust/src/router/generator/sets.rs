use super::*;
use crate::{
    plain::{self, Kind},
    ruleset,
};

#[derive(Default)]
pub(super) struct Sets {
    pub route: Vec<String>,
    pub query: Vec<String>,
    pub response: Vec<String>,
}

pub(in crate::router) fn extension(v: &str) -> String {
    v.rsplit('/')
        .next()
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .rsplit_once('.')
        .map_or(String::new(), |(_, ext)| ext.to_ascii_lowercase())
}

pub(in crate::router) fn hint(reference: &str) -> &'static str {
    let hint = reference.to_ascii_lowercase();
    if ["geosite", "domain", "adguard", "filter"]
        .iter()
        .any(|s| hint.contains(s))
    {
        "domains"
    } else if ["geoip", "subnet", "cidr"].iter().any(|s| hint.contains(s)) {
        "subnets"
    } else {
        "unknown"
    }
}

pub(in crate::router) fn community(name: &str) -> Option<bool> {
    match name {
        "discord" | "meta" | "twitter" | "cloudflare" | "cloudfront" | "digitalocean"
        | "hetzner" | "ovh" | "telegram" | "roblox" => Some(true),
        "russia_inside" | "russia_outside" | "ukraine_inside" | "geoblock" | "block" | "porn"
        | "news" | "anime" | "youtube" | "hdrezka" | "tiktok" | "google_ai" | "google_play"
        | "hodca" | "ads_hagezi_pro" | "supercell" | "github" => Some(false),
        _ => None,
    }
}

impl Generator<'_> {
    fn register(&mut self, rule: Value) {
        if !self.cfg["route"]
            .items("rule_set")
            .iter()
            .any(|v| v["tag"] == rule["tag"])
        {
            array(&mut self.cfg["route"]["rule_set"]).push(rule);
        }
    }
    fn update_interval(&self) -> String {
        if !self.settings.flag("list_update_enabled", true) {
            return "876000h".into();
        }
        let value = self.settings.opt("update_interval", "1d");
        if value.is_empty() {
            return "1d".into();
        }
        if duration(&value).is_some_and(|n| n > 0. && n < 3600.)
            && value.bytes().any(|b| b.is_ascii_alphabetic())
        {
            "1h".into()
        } else {
            value
        }
    }

    fn reference(
        &mut self,
        section: &str,
        reference: &str,
        service: bool,
    ) -> Result<(String, bool)> {
        let (id, addr, mixed) = if let Some(mixed) = community(reference) {
            let id = if service {
                format!("{section}-{reference}-community-ruleset")
            } else {
                format!("builtin-{reference}-ruleset")
            };
            let feeds = &self.settings["__feeds"];
            let url = match reference {
                "ads_hagezi_pro" | "supercell" | "github" => feeds.s(reference),
                _ => format!("{}/{reference}.srs", feeds.s("base")),
            };
            (id, url, mixed)
        } else if service {
            return Err(invalid(format!("unknown community list {reference}")));
        } else {
            let ip = hint(reference) == "subnets";
            (
                format!("inline-custom-{}-ruleset", hash12(reference)),
                reference.into(),
                ip,
            )
        };
        let ext = extension(reference);
        let format = if ext == "json" { "source" } else { "binary" };
        if addr.starts_with('/') && community(reference).is_none() {
            if !matches!(ext.as_str(), "json" | "srs") {
                return Err(invalid(
                    "local rule_set extension is not supported by sing-box config generation",
                ));
            }
            self.register(json!({"type":"local","tag":id,"format":format,"path":addr}));
        } else {
            if !addr.starts_with("http://")
                && !addr.starts_with("https://")
                && community(reference).is_none()
            {
                return Err(invalid(
                    "rule_set reference is not supported by sing-box config generation",
                ));
            }
            let mut rule = json!({"type":"remote","tag":id,"format":format,"url":addr});
            if service {
                set(&mut rule, "update_interval", self.update_interval());
            }
            let dest = download(self.settings, "lists");
            if !dest.is_empty() {
                set(&mut rule, "download_detour", out_tag(&dest));
            }
            if !service {
                set(&mut rule, "update_interval", self.update_interval());
            }
            self.register(rule);
        }
        Ok((id, mixed))
    }

    fn local_lists(&self, name: &str, path: &Path, refs: &[String], dns_only: bool) -> Result<()> {
        let local: Vec<_> = refs.iter().filter(|s| s.starts_with('/')).collect();
        if local.is_empty() {
            return Ok(());
        }
        let previous = !read_json(path).items("rules").is_empty();
        if previous && refs.iter().any(|s| !s.is_empty() && !s.starts_with('/')) {
            return Ok(());
        }
        let mut available = vec![];
        let mut missing = false;
        for file in local {
            if fs::File::open(file).is_ok() {
                available.push(file);
            } else {
                eprintln!("local domain/IP list not found: {file}");
                missing = true;
            }
        }
        if missing && previous {
            eprintln!("keeping the previous domain/IP list set of rule {name}");
            return Ok(());
        }
        let mut source = json!({"version":3,"rules":[]});
        for file in available {
            for (kind, key) in [(Kind::Domains, "domain_suffix"), (Kind::Subnets, "ip_cidr")] {
                if dns_only && key == "ip_cidr" {
                    continue;
                }
                source = plain::extend(source, kind, key, Path::new(file).as_os_str()).map_err(
                    |_| Failure(1, format!("failed to import local list of rule {name}")),
                )?;
            }
        }
        let mut data = json_text(&source);
        data.push('\n');
        replace(path, data.as_bytes(), 0o644)?;
        Ok(())
    }

    pub(super) fn sets(&mut self, s: &Value, dns_only: bool) -> Result<Sets> {
        let name = s.s(".name");
        let data = &s["__inputs"];
        let mut sets = Sets::default();
        for key in ["community", "rule_sets", "subnets"] {
            if dns_only && key == "subnets" {
                continue;
            }
            for reference in strings(&data[key]) {
                let (id, ip) = self.reference(&name, &reference, key == "community")?;
                if !dns_only {
                    sets.route.push(id.clone());
                }
                if ip && self.version.modern {
                    sets.response.push(id);
                } else if !ip || key == "community" {
                    sets.query.push(id);
                }
            }
        }
        for kind in ["domains", "subnets"] {
            let domains = kind == "domains";
            if !domains && dns_only {
                continue;
            }
            let references = s.list(if domains {
                "remote_domain_lists"
            } else {
                "remote_subnet_lists"
            });
            let mut materialize = false;
            let mut remote = vec![];
            for addr in references.iter().filter(|s| !s.is_empty()) {
                if matches!(extension(addr).as_str(), "json" | "srs") {
                    remote.push(self.reference(&name, addr, false)?.0);
                } else {
                    materialize = true;
                }
            }
            if materialize {
                let id = format!("{name}-remote-{kind}-ruleset");
                let path = self.rulesets.join(format!("{id}.json"));
                if !read_json(&path)["rules"].is_array() {
                    return Err(invalid(format!(
                        "remote {kind} ruleset for '{name}' is missing or invalid"
                    )));
                }
                self.register(json!({"type":"local","tag":id,"format":"source","path":path}));
                remote.push(id);
            }
            for id in remote {
                if dns_only {
                    sets.query.push(id.clone());
                } else {
                    sets.route.push(id.clone());
                }
                if domains {
                    sets.query.push(id);
                }
            }
        }
        let refs = s.list("domain_ip_lists");
        if !refs.is_empty() {
            let id = format!("{name}-lists-ruleset");
            let path = self.rulesets.join(format!("{id}.json"));
            self.local_lists(&name, &path, &refs, dns_only)?;
            let info = ruleset::info(&read_json(&path));
            if info.on("rules") {
                self.register(json!({"type":"local","tag":id,"format":"source","path":path}));
                if !dns_only {
                    sets.route.push(id.clone());
                }
                if self.version.modern && info.on("addresses") {
                    sets.response.push(id);
                } else if info.on("domains") {
                    sets.query.push(id);
                }
            }
        }
        Ok(sets)
    }
}
