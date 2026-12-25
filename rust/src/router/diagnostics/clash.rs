//! One short-lived client per CLI operation. Use a private header file
//! rather than exposing the controller secret through /proc/*/cmdline.
use super::*;
use status::encode;
type Reply<T> = std::result::Result<T, Value>;
fn error(code: &str, detail: &str) -> Value {
    let message = if detail.is_empty() {
        match code {
            "clash_api_timeout" => "The Clash API did not answer in time",
            "clash_api_unreachable" => "The Clash API is not reachable",
            "clash_api_unavailable" => "The Clash API did not list its proxies",
            "clash_api_auth_unavailable" => "The Clash API credentials could not be prepared",
            "clash_api_invalid_response" => "The Clash API answer is not JSON",
            "clash_api_error" => "The Clash API answered with an error",
            "latency_failed" => "The delay test measured no delay",
            _ => code,
        }
    } else {
        detail
    };
    json!({"success":false,"error":code,"message":message})
}
fn auth(s: &Value) -> Result<Option<Temp>> {
    let secret = s.s("yacd_secret_key");
    let secret = secret.trim();
    if secret.is_empty() {
        return Ok(None);
    }
    require(!secret.contains(['\n', '\r', '\0']))?;
    let dir = state_dir().join("clash-auth");
    let path = dir.join(stamp());
    let file = if cache::private_dir(&dir).is_ok()
        && OpenOptions::new()
            .create_new(true)
            .mode(0o600)
            .write(true)
            .open(&path)
            .is_ok()
    {
        Temp(path.to_string_lossy().into_owned())
    } else {
        Temp::new()?
    };
    fs::set_permissions(&file.0, fs::Permissions::from_mode(0o600))?;
    checked_file(&file.0, format!("Authorization: Bearer {secret}\n"))?;
    Ok(Some(file))
}
fn timeout(ms: &str, group: &Value) -> u64 {
    let base = decimal(ms)
        .filter(|&n| n > 0)
        .map_or(5, |n| n.div_ceil(1000) + 2);
    if is_group(group) {
        base.max((group.items("all").len() as u64).div_ceil(10).max(1) * 15 + 2)
    } else {
        base
    }
}
fn is_group(proxy: &Value) -> bool {
    proxy.s("type").eq_ignore_ascii_case("urltest")
}
pub(super) fn testable(v: &Value) -> bool {
    !matches!(
        v.s("type").to_ascii_lowercase().as_str(),
        "" | "direct" | "selector" | "urltest" | "fallback" | "block" | "dns"
    )
}
fn raw(cmd: &mut Command) -> Reply<String> {
    match cmd.output() {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) if o.status.code() == Some(28) => Err(error("clash_api_timeout", "")),
        _ => Err(error("clash_api_unreachable", "")),
    }
}
fn answer(cmd: &mut Command) -> Reply<Value> {
    let v = parsed(&raw(cmd)?);
    if v.is_null() {
        return Err(error("clash_api_invalid_response", ""));
    }
    if let Some(message) = v["message"].as_str() {
        return Err(error("clash_api_error", message));
    }
    Ok(v)
}
pub(super) struct Client {
    base: String,
    header: Option<Temp>,
    url: String,
}
impl Client {
    pub fn new(router: &Router) -> Result<Self> {
        let s = router.settings()?;
        let header = auth(&s)?;
        let address = singbox::service::listen(&s, true);
        let address = if address.is_empty() {
            "127.0.0.1"
        } else {
            address.as_str()
        };
        let base = format!(
            "{address}:{}",
            env_or("SB_CLASH_API_CONTROLLER_PORT", "9090")
        );
        let mut url = s.s("latency_test_url");
        if url.is_empty() {
            url = env_or("DEFAULT_LATENCY_TEST_URL", probe::DEFAULT_URL)
        }
        Ok(Self { header, base, url })
    }
    fn curl(&self, seconds: u64) -> Command {
        let mut curl = command(
            "curl",
            &[
                "-q",
                "-s",
                "--noproxy",
                "*",
                "--connect-timeout",
                "2",
                "--max-time",
                &seconds.to_string(),
            ],
        );
        if let Some(file) = &self.header {
            curl.args(["-H", &format!("@{}", file.0)]);
        }
        curl
    }
    fn get(&self, path: &str) -> Reply<Value> {
        answer(self.curl(5).arg(format!("{}/{path}", self.base)))
    }
    pub fn proxies(&self) -> Reply<Value> {
        let mut data = self
            .get("proxies")
            .map_err(|_| error("clash_api_unavailable", ""))?;
        if !data["proxies"].is_object() {
            return Err(error("clash_api_unavailable", ""));
        }
        Ok(data["proxies"].take())
    }
    fn delay(&self, tag: &str, ms: &str, url: &str, group: Option<&Value>) -> Reply<Value> {
        let path = if group.is_some() { "group" } else { "proxies" };
        let endpoint = format!("{}/{path}/{}/delay", self.base, encode(tag));
        let mut cmd = self.curl(timeout(ms, group.unwrap_or(&Value::Null)));
        cmd.args([
            "-G",
            &endpoint,
            "--data-urlencode",
            &format!("url={url}"),
            "--data-urlencode",
            &format!("timeout={ms}"),
        ]);
        let v = answer(&mut cmd).map_err(|e| {
            if e["error"] == "clash_api_error" {
                error("latency_failed", &e.s("message"))
            } else {
                e
            }
        })?;
        let measured = |value: &Value| value.as_f64().is_some_and(|n| n > 0.);
        if group.is_some() && v.as_object().is_some_and(|m| m.values().any(measured))
            || group.is_none() && measured(&v["delay"])
        {
            Ok(v)
        } else {
            Err(error("latency_failed", ""))
        }
    }
    pub fn measured(&self, tag: &str) -> bool {
        match self.delay(tag, "5000", &self.url, None) {
            Ok(_) => true,
            Err(e) => e["error"] == "latency_failed",
        }
    }
    fn batch(&self, router: &Router, input: &str, ms: &str, file: &str) -> Reply<Value> {
        let raw = parsed(input);
        let mut tags = raw
            .as_array()
            .and_then(|values| {
                values
                    .iter()
                    .map(|v| v.as_str().filter(|s| !s.is_empty()))
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| {
                error(
                    "invalid_input",
                    "proxy_tags_json must be a JSON array of non-empty strings",
                )
            })?;
        let count = tags.len();
        let progress = |done: usize, failed: usize| {
            if !file.is_empty() {
                router.check(
                    "service/ui",
                    &[
                        "latency-progress-state",
                        file,
                        &done.to_string(),
                        &count.to_string(),
                        &failed.to_string(),
                    ],
                );
            }
        };
        progress(0, 0);
        let proxies = self.proxies()?;
        tags.sort_by_key(|&tag| is_group(&proxies[tag]));
        let mut failed = 0;
        for (i, tag) in tags.iter().enumerate() {
            let proxy = &proxies[*tag];
            if self
                .delay(tag, ms, &self.url, is_group(proxy).then_some(proxy))
                .is_err()
            {
                failed += 1
            }
            progress(i + 1, failed)
        }
        if count > 0 && failed == count {
            let mut value = error(
                "latency_failed",
                &format!("None of {count} delay tests measured a delay"),
            );
            value["count"] = count.into();
            value["failed"] = true.into();
            value["failed_count"] = failed.into();
            return Err(value);
        }
        Ok(json!({"success":true,"count":count,"failed":failed>0,"failed_count":failed}))
    }
    fn change(&self, action: &str, key: &str, tag: &str, origin: &str) -> Reply<Value> {
        let (method, path, mode) = match action {
            "set_group_proxy" => (
                "PUT",
                format!("proxies/{}", encode(key)),
                "clash-set-group-proxy-result",
            ),
            "close_connection" => (
                "DELETE",
                format!("connections/{}", encode(key)),
                "clash-close-connection-result",
            ),
            _ => (
                "DELETE",
                "connections".into(),
                "clash-close-all-connections-result",
            ),
        };
        let manual = method == "PUT" && origin != "auto";
        let _held = manual.then(priority::temporary::hold);
        let mut cmd = self.curl(5);
        cmd.args([
            "-X",
            method,
            "-w",
            "\n%{http_code}",
            &format!("{}/{path}", self.base),
        ]);
        if method == "PUT" {
            cmd.arg("--data-raw").arg(json_text(&json!({"name":tag})));
        }
        let value = status::clash_result(mode, key, tag, &raw(&mut cmd)?);
        if value["success"] != true {
            return Err(value);
        }
        if manual {
            lifecycle::remember(key, tag);
            priority::temporary::forget(key)
        }
        Ok(value)
    }
    fn request(&self, router: &Router, args: &[&str]) -> Reply<Value> {
        let (method, a, b, c) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3));
        let invalid = |s: &str| Err(error("invalid_input", s));
        let ms = if b.is_empty() { "5000" } else { b };
        match method {
            "get_provider" if a.is_empty() => invalid("provider_tag required"),
            "get_provider" | "get_proxies" | "get_connections" => {
                let path = match method {
                    "get_provider" => format!("providers/proxies/{}", encode(a)),
                    "get_connections" => "connections".into(),
                    _ => "proxies".into(),
                };
                let v = self.get(&path)?;
                if !v.is_object()
                    || method == "get_proxies" && !v["proxies"].is_object()
                    || method == "get_provider" && !v["proxies"].is_array()
                {
                    Err(error("clash_api_invalid_response", ""))
                } else {
                    Ok(v)
                }
            }
            "get_proxy_latency" if a.is_empty() => invalid("proxy_tag required"),
            "get_proxy_latency" => self.delay(
                a,
                if b.is_empty() { "2000" } else { b },
                if c.is_empty() { &self.url } else { c },
                None,
            ),
            "get_proxy_latencies" if a.is_empty() => invalid("proxy_tags_json required"),
            "get_proxy_latencies" => self.batch(router, a, ms, c),
            "get_group_latency" if a.is_empty() => invalid("group_tag required"),
            "get_group_latency" => self.delay(a, ms, &self.url, Some(&self.proxies()?[a])),
            "set_group_proxy" if a.is_empty() || b.is_empty() => {
                invalid("group_tag and proxy_tag required")
            }
            "close_connection" if a.is_empty() => invalid("connection_id required"),
            "set_group_proxy" | "close_connection" | "close_all_connections" => {
                self.change(method, a, b, c)
            }
            _ => {
                let mut answer = error("invalid_input", "unknown action");
                answer["available"] = json!([
                    "get_proxies",
                    "get_provider",
                    "get_connections",
                    "get_proxy_latency",
                    "get_proxy_latencies",
                    "get_group_latency",
                    "set_group_proxy",
                    "close_connection",
                    "close_all_connections"
                ]);
                Err(answer)
            }
        }
    }
}
pub(in crate::router) fn query(router: &Router, args: &[&str]) -> Reply<Value> {
    Client::new(router)
        .map_err(|_| error("clash_api_auth_unavailable", ""))
        .and_then(|c| c.request(router, args))
}
pub(super) fn action(router: &Router, args: &[&str]) -> u8 {
    if arg(args, 0) == "clash-api-ready" {
        return u8::from(
            !Client::new(router)
                .is_ok_and(|c| c.get("version").is_ok_and(|v| !v["version"].is_null())),
        );
    }
    let result = query(router, &args[1..]);
    let rc = u8::from(result.is_err());
    println!("{}", json_text(&result.unwrap_or_else(|v| v)));
    rc
}
