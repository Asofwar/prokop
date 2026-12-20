//! Retain one copy of the named templates shared with LuCI and the
//! compatibility backend. Validate the effective arguments here.
use super::*;
pub(in crate::router) struct Catalog {
    pub constants: Value,
    pub entries: Vec<Value>,
}
impl Catalog {
    pub fn load(router: &Router) -> Result<Self> {
        let mut data = router.data("autotune-templates", json!({}))?;
        Ok(Self {
            constants: data["constants"].take(),
            entries: std::mem::take(array(&mut data["entries"])),
        })
    }
    pub fn find(&self, id: &str) -> Option<&Value> {
        self.entries.iter().find(|e| e["id"] == id)
    }
    pub fn binary(&self, provider: &str) -> String {
        self.constants.s(if provider == "zapret2" {
            "ZAPRET2_NFQWS2_BIN"
        } else {
            "ZAPRET_NFQWS_BIN"
        })
    }
    pub fn prefix(&self, provider: &str, queue: &str) -> Vec<String> {
        let mut prefix = vec![self.binary(provider), format!("--qnum={queue}")];
        let mark = self.constants.s("ZAPRET_DESYNC_MARK");
        if provider == "zapret2" {
            let lua = self.constants.s("ZAPRET2_PROVIDER_LUA_DIR");
            prefix.extend([
                format!("--fwmark={mark}"),
                format!("--lua-init=@{lua}/zapret-lib.lua"),
                format!("--lua-init=@{lua}/zapret-antidpi.lua"),
            ])
        } else {
            prefix.push(format!("--dpi-desync-fwmark={mark}"))
        }
        prefix
    }
    fn rejection(&self, e: &Value) -> Option<String> {
        let raw = e.s("nfqws_opt");
        if !raw.is_empty() {
            if raw.contains("ipfrag") {
                return Some("ipfrag_unsupported_by_isolation".into());
            }
            let provider = e.s("provider");
            let z2 = provider == "zapret2";
            let legacy = if z2 {
                String::new()
            } else {
                self.constants.s("ZAPRET_LEGACY_DEFAULT_NFQWS_OPT")
            };
            let checked = providers::validation::check(&provider, &raw, &legacy);
            if checked["valid"] != true {
                return Some(format!("validator: {}", checked.s("message")));
            }
            let prefix = self.prefix(&provider, &env_or("PROKOP_AUTOTUNE_QUEUE", "4600"));
            let bin = &prefix[0];
            let name = if z2 { "nfqws2" } else { "nfqws" };
            if !fs::metadata(bin).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            {
                return Some(format!("{name}_unavailable"));
            }
            if execute(
                Command::new(bin)
                    .arg("--dry-run")
                    .args(&prefix[1..])
                    .args(raw.split_ascii_whitespace())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            ) != 0
            {
                return Some(format!("{name}_dry_run_rejected"));
            }
        }
        e["probe_unavailable"].as_str().map(String::from)
    }
    pub fn validate(&self, e: &Value) -> Value {
        let mut answer = json!({});
        for key in [
            "id",
            "provider",
            "tier",
            "ttl_based",
            "family",
            "protocol",
            "port",
            "rank",
            "nfqws_opt",
            "description",
        ] {
            answer[key] = e[key].clone()
        }
        let reason = self.rejection(e);
        answer["enabled"] = reason.is_none().into();
        answer["state"] = if reason.is_some() {
            "unsupported"
        } else {
            "supported"
        }
        .into();
        answer["reason"] = reason.into();
        answer
    }
    pub fn all(&self) -> Vec<Value> {
        self.entries
            .iter()
            .map(|entry| self.validate(entry))
            .collect()
    }
}
pub(in crate::router) fn action(router: &Router, args: &[&str]) -> Result<u8> {
    let data = Catalog::load(router)?;
    let id = arg(args, 1);
    let value = match arg(args, 0) {
        "list" => Value::Array(data.entries),
        "validate" if id.is_empty() => Value::Array(data.all()),
        "validate" => match data.find(id) {
            None => json!({"id":id,"state":"unsupported","reason":"unknown_candidate"}),
            Some(v) => data.validate(v),
        },
        _ => return Ok(1),
    };
    println!("{}", json_text(&value));
    Ok(u8::from(value["reason"] == "unknown_candidate"))
}
