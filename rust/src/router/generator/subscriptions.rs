use super::*;
use crate::links::share;
use nodes::Pool;
use std::collections::BTreeMap;

fn first(path: &str) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .split('\n')
        .next()
        .unwrap_or_default()
        .to_string()
}

fn matches_source(path: &str, source: &Value, persistent: bool) -> bool {
    let entry = source.s("id");
    if persistent && entry.is_empty() {
        return true;
    }
    let (url, agent) = entry.trim().split_once(" | ").unwrap_or((entry.trim(), ""));
    let ua = source.s("user_agent");
    let expected = if persistent || ua.is_empty() {
        agent.trim()
    } else {
        &ua
    };
    let cached = first(&format!("{path}.user_agent"));
    if first(&format!("{path}.url")) != url.trim() || !expected.is_empty() && expected != cached {
        return false;
    }
    if persistent {
        return !cached.is_empty();
    }
    let hwid = source.s("hwid");
    hwid.is_empty() || hwid == first(&format!("{path}.hwid"))
}

pub(in crate::router) fn metadata_items(v: &Value) -> Vec<Value> {
    let items = if v.is_array() {
        values(v)
    } else {
        std::slice::from_ref(v)
    };
    items
        .iter()
        .filter(|v| v.as_object().is_some_and(|o| o.len() > 1))
        .cloned()
        .collect()
}

pub(in crate::router) fn marker(v: &Value) -> (String, Option<usize>) {
    let section = if !v["sourceSection"].is_null() {
        "sourceSection"
    } else {
        "source_section"
    };
    let index = if !v["sourceIndex"].is_null() {
        "sourceIndex"
    } else {
        "source_index"
    };
    (v.s(section), v.s(index).parse().ok())
}

fn field(v: &Value, key: &str, alt: &str, default: &str) -> String {
    let mut name = v.s(key);
    if name.is_empty() {
        name = v.s(alt);
    }
    if name.is_empty() {
        default.to_owned()
    } else {
        name
    }
}

fn group(v: &Value) -> bool {
    matches!(v.s("type").as_str(), "selector" | "urltest") && v.on("__prokop_allow_group")
}

fn refs(v: &Value) -> impl Iterator<Item = String> {
    [v.s("tag"), v.s("remark")]
        .into_iter()
        .filter(|s| !s.is_empty())
}

fn rewrite(node: &mut Value, tags: &HashMap<String, String>, source: &HashSet<String>) {
    let detour = node.s("detour");
    if let Some(mapped) = tags.get(&detour) {
        node["detour"] = mapped.clone().into();
    } else if source.contains(&detour) {
        remove(node, "detour");
    }
    if node["outbounds"].is_array() {
        let members: Vec<_> = strings(&node["outbounds"])
            .iter()
            .filter_map(|v| tags.get(v).cloned())
            .collect();
        let default = node.s("default");
        let default = tags.get(&default).unwrap_or(&default);
        if node["type"] == "urltest" || members.is_empty() {
            remove(node, "default");
        } else {
            node["default"] = if members.contains(default) {
                default
            } else {
                &members[0]
            }
            .clone()
            .into();
        }
        node["outbounds"] = members.into();
    }
}

fn limit(nodes: &mut Vec<Value>, max: usize) -> (usize, usize) {
    let total = nodes.iter().filter(|node| !group(node)).count();
    if max == 0 || total <= max {
        return (total, 0);
    }
    let mut removed = HashSet::new();
    let mut n = 0;
    nodes.retain(|v| {
        if group(v) {
            return true;
        }
        n += 1;
        if n <= max {
            return true;
        }
        removed.extend(refs(v));
        false
    });
    loop {
        let prev = nodes.len();
        nodes.retain(|v| {
            if removed.contains(&v.s("detour"))
                || group(v)
                    && v.items("outbounds")
                        .iter()
                        .all(|m| removed.contains(&text(m)))
            {
                removed.extend(refs(v));
                false
            } else {
                true
            }
        });
        if prev == nodes.len() {
            break;
        }
    }
    (total, total - nodes.iter().filter(|v| !group(v)).count())
}

impl Generator<'_> {
    fn metadata(&self, name: &str, id: &str, i: usize, source: &Value, pool: &mut Pool) {
        let state = env_or("PROKOP_RUNTIME_STATE_DIR", "/var/run/prokop");
        let legacy = env_or(
            "PROKOP_SUBSCRIPTION_METADATA_DIR",
            &format!("{state}/subscription-metadata"),
        );
        let mut entries = vec![];
        for key in [name, id] {
            let file = format!("{key}.json");
            let current = self.cache_dir.join(&file);
            let cache = read_json(if current.exists() {
                current
            } else {
                self.old_cache.join(&file)
            });
            entries = metadata_items(&cache["subscriptionMetadata"]);
            if entries.is_empty() {
                entries = metadata_items(&read_json(Path::new(&legacy).join(file)));
            }
            if !entries.is_empty() {
                break;
            }
        }
        if entries.iter().any(|v| {
            let (n, j) = marker(v);
            !n.is_empty() || j.is_some()
        }) {
            entries.retain(|v| {
                let (n, j) = marker(v);
                if n.is_empty() {
                    j == Some(i)
                } else {
                    n == id
                }
            });
        } else {
            entries = entries.into_iter().skip(i - 1).take(1).collect();
        }
        if entries.is_empty() {
            let root = env_or(
                "PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR",
                "/etc/prokop/subscription-cache",
            );
            let path = format!("{root}/{id}");
            if matches_source(&path, source, true) {
                entries = metadata_items(&read_json(format!("{path}.metadata.json")));
            }
        }
        for mut entry in entries {
            set(&mut entry, "sourceIndex", i);
            set(&mut entry, "sourceSection", id);
            array(&mut pool.state["subscriptionMetadata"]).push(entry);
        }
    }

    pub(super) fn source(
        &mut self,
        name: &str,
        i: usize,
        source: &Value,
        pool: &mut Pool,
    ) -> Result<()> {
        let id = format!("{name}-subscription-{i}");
        let root = env_or("TMP_SUBSCRIPTION_FOLDER", "/tmp/sing-box/subscriptions");
        let path = format!("{root}/{id}");
        if !matches_source(&path, source, false) {
            return Ok(());
        }
        let mut file = read_json(format!("{path}.json"));
        if file.items("outbounds").is_empty() {
            return Ok(());
        }
        let mut notice = |info: Value| {
            let mut notice = json!({"sourceIndex":i, "sourceSection":id});
            if let (Value::Object(all), Value::Object(details)) = (&mut notice, info) {
                all.extend(details);
            }
            array(&mut pool.state["subscriptionNotices"]).push(notice);
        };
        let count = file.number("placeholders", 0);
        if count > 0 {
            notice(json!({"kind":"placeholders","count":count}));
        }
        let mut skipped = BTreeMap::<String, usize>::new();
        let mut pins = 0;
        let mut nodes = std::mem::take(array(&mut file["outbounds"]));
        let source_refs: HashSet<_> = nodes.iter().flat_map(refs).collect();
        let warn = |node: &Value, reason: &str| {
            eprintln!(
                "skipped incompatible subscription outbound for rule '{name}': {} ({reason})",
                field(node, "remark", "tag", "unknown")
            )
        };
        nodes.retain(|v| {
            let kind = if v.is_object() {
                let k = v.s("type");
                if k.is_empty() {
                    "missing-type".to_string()
                } else {
                    k
                }
            } else {
                "non-object".to_string()
            };
            if !group(v)
                && !matches!(
                    kind.as_str(),
                    "vless"
                        | "vmess"
                        | "trojan"
                        | "shadowsocks"
                        | "socks"
                        | "hysteria2"
                        | "tuic"
                        | "anytls"
                )
            {
                if !matches!(
                    kind.as_str(),
                    "direct" | "selector" | "urltest" | "block" | "dns"
                ) {
                    *skipped.entry(kind).or_default() += 1;
                }
                return false;
            }
            if !self.version.xhttp && compat::xhttp(v) {
                warn(v, "XHTTP requires sing-box-extended");
                return false;
            }
            if let Some(err) = self.version.encryption(v) {
                warn(v, &err);
                return false;
            }
            if !self.version.pins
                && !v["tls"].items("certificate_sha256").is_empty()
                && v["tls"]["insecure"] != true
            {
                pins += 1;
            }
            true
        });
        // A rejected server can remove another hop, then the group which
        // mentioned it. Never turn a broken detour into a direct connection.
        loop {
            let prev = nodes.len();
            let kept: HashSet<_> = nodes.iter().flat_map(refs).collect();
            nodes.retain(|v| {
                let detour = v.s("detour");
                if source_refs.contains(&detour) && !kept.contains(&detour) {
                    warn(
                        v,
                        &format!("detour depends on unavailable outbound '{detour}'"),
                    );
                    return false;
                }
                if group(v) && !v.items("outbounds").iter().any(|n| kept.contains(&text(n))) {
                    warn(v, "group has no compatible outbounds");
                    return false;
                }
                true
            });
            if prev == nodes.len() {
                break;
            }
        }
        if pins > 0 {
            notice(json!({"kind":"certificate_pin","count":pins}));
        }
        let tests: HashSet<_> = nodes
            .iter()
            .filter(|v| v["type"] == "urltest")
            .flat_map(|v| strings(&v["outbounds"]))
            .filter(|s| !s.is_empty())
            .collect();
        let detours: HashSet<_> = nodes
            .iter()
            .map(|v| v.s("detour"))
            .filter(|s| !s.is_empty())
            .collect();
        let include = source.flag("include_urltest_groups", true);
        if !include {
            let omit = dns::host(&source.s("id")).eq_ignore_ascii_case("sub.flintnet.pro");
            nodes.retain(|v| {
                !(group(v) && v["type"] == "urltest" || omit && tests.contains(&v.s("tag")))
            });
        }
        let max = source.number("max_nodes", 0).max(0) as usize;
        let (total, dropped) = limit(&mut nodes, max);
        if dropped > 0 {
            eprintln!("subscription source {i} of rule '{name}' has {total} servers; only the first {max} are used (server limit of the source), {dropped} left out");
            notice(json!({"kind":"node_limit","limit":max,"total":total,"dropped":dropped}));
        } else if max == 0 && total > 500 {
            notice(json!({"kind":"large_source","total":total,"suggested":500}));
        }
        if source.flag("dashboard_metadata_enabled", true) {
            self.metadata(name, &id, i, source, pool);
        }
        let prefix = source.s("node_prefix").trim().to_owned();
        let mut names = Vec::with_capacity(nodes.len());
        let mut tags = HashMap::new();
        for (j, node) in nodes.iter().enumerate() {
            let fallback = format!("server-{}", j + 1);
            let mut display = field(node, "remark", "tag", &fallback);
            let mut base = field(node, "tag", "remark", &fallback);
            if !prefix.is_empty() {
                display = format!("{prefix} {display}");
                base = display.clone();
            }
            let key = if self.providers && !group(node) {
                format!("{name}/{base}")
            } else {
                base.clone()
            };
            let tag = self.tags.unique(&key);
            tags.insert(base, tag.clone());
            for alias in refs(node) {
                tags.insert(alias, tag.clone());
            }
            names.push((tag, display));
        }
        if !skipped.is_empty() {
            let parts = skipped
                .iter()
                .map(|(t, n)| format!("{n}x {t}"))
                .collect::<Vec<_>>();
            eprintln!(
                "skipped unsupported subscription outbounds for rule '{name}': {}",
                parts.join("; ")
            );
        }
        for (mut node, (tag, display)) in nodes.into_iter().zip(names) {
            let is_group = group(&node);
            let old = node.s("tag");
            let by_test = tests.contains(&old);
            let by_detour = detours.contains(&old);
            let hidden = by_test && include && source.flag("hide_urltest_group_outbounds", true)
                || by_detour && source.flag("hide_detour_outbounds", true)
                || !by_test && !by_detour && node.on("__prokop_hidden");
            let link = if is_group {
                None
            } else {
                share::copyable(&node)
                    .map(str::to_owned)
                    .or_else(|| share::serialize(&node))
            };
            let desc = node.s("__prokop_description");
            let filter = strings(&node["__prokop_filter_names"])
                .into_iter()
                .map(|alias| {
                    if prefix.is_empty() {
                        alias
                    } else {
                        format!("{prefix} {alias}")
                    }
                })
                .collect::<Vec<_>>();
            let pin_name = field(&node, "remark", "tag", &tag);
            let Some(object) = node.as_object_mut() else {
                continue;
            };
            object.retain(|key, _| publish_field(key));
            if matches!(node.s("type").as_str(), "hysteria2" | "tuic") && node["tls"].is_object() {
                remove(&mut node["tls"], "utls");
            }
            node["tag"] = tag.clone().into();
            self.version.pin(&mut node, &pin_name);
            rewrite(&mut node, &tags, &source_refs);
            if node["type"] == "urltest" {
                self.override_group(&mut node, name, &tag);
                let seed = self.seed.get_or_init(|| groups::seed(self.fixture));
                groups::rotate(&mut node["outbounds"], seed, &tag);
            }
            if is_group && node.items("outbounds").is_empty() {
                eprintln!("skipped empty subscription group for rule '{name}': {display}");
                continue;
            }
            if !is_group {
                pool.candidates.push(tag.clone());
            }
            pool.remember(&node, &display);
            if let Some(link) = link {
                pool.state["links"][&tag] = link.into();
            }
            if !desc.is_empty() {
                pool.state["outboundMetadata"]["descriptions"][&tag] = desc.into();
            }
            pool.state["outboundMetadata"]["filterNames"][&tag] = filter.into();
            if !hidden {
                pool.visible.push(tag);
                pool.remember_group(&node, &display);
            }
            self.push("outbounds", node);
        }
        Ok(())
    }
}

fn publish_field(key: &str) -> bool {
    !matches!(key, "tag" | "remark" | "share_link") && !key.starts_with("__")
}

#[test]
fn subscription_metadata_cannot_leak_to_sing_box() {
    for key in [
        "remark",
        "share_link",
        "tag",
        "__prokop_hidden",
        "__forkop_description",
    ] {
        assert!(!publish_field(key));
    }
    for key in ["type", "server", "server_port", "tls"] {
        assert!(publish_field(key));
    }
}
