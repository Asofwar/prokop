use super::*;

pub(super) fn from_args(args: &[&str]) -> Value {
    let mut actions = json!({"service":[],"latency":[],"component":[],"subscription":[]});
    for line in input().lines() {
        let Some((kind, path)) = line.trim().split_once('\t') else {
            continue;
        };
        if !KINDS.contains(&kind) {
            continue;
        }
        let mut job = read_json(path);
        if job["running"].is_boolean() {
            job["job_id"] = Path::new(path)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .as_ref()
                .into();
            array(&mut actions[kind]).push(job);
        }
    }
    let n = |i| number(arg(args, i));
    let status = |i| field_or(args, i, status_text(n(i - 2) == 1, n(i - 1) == 1));
    json!({"service":{
        "prokop":{"running":n(1),"enabled":n(2),"status":status(3),"dns_configured":n(4)},
        "sing_box":{"running":n(5),"enabled":n(6),"status":status(7)}
    },"capabilities":{
        "sing_box_extended":n(8),"sing_box_tiny":n(9),"sing_box_compressed":n(10),"sing_box_tailscale":n(11),
        "zapret_installed":n(12),"zapret2_installed":n(13),"byedpi_installed":n(14)
    },"actions":actions})
}
fn stage(s: &Value) -> &str {
    match s.as_str().unwrap_or_default() {
        name @ ("resolve" | "lists" | "download" | "verify" | "backup" | "prepare" | "stop"
        | "install" | "remove" | "apply" | "start" | "restart" | "check" | "rollback") => name,
        _ => "",
    }
}
pub(in crate::router) fn component_progress(raw: &Value) -> Option<Value> {
    if raw["format"] != 1 {
        return None;
    }
    let positive = |v: &Value| v.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64);
    let stages: Vec<_> = raw
        .items("stages")
        .iter()
        .filter_map(|item| {
            let id = stage(&item["id"]);
            if id.is_empty() {
                return None;
            }
            let start = positive(&item["started_at"])?;
            Some(json!({"id":id,"started_at":start,"finished_at":positive(&item["finished_at"])}))
        })
        .take(32)
        .collect();
    let outcome = raw["outcome"]
        .as_str()
        .filter(|s| matches!(*s, "done" | "failed"))
        .unwrap_or_default();
    let mut out = json!({"stage":stage(&raw["stage"]),"stages":stages,"download":null,"outcome":outcome,
        "started_at":positive(&raw["started_at"]),"updated_at":positive(&raw["updated_at"])});
    let d = &raw["download"];
    if d.is_object() {
        let file: String = d
            .s("file")
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_ascii_control())
            .take(120)
            .collect();
        let mut data = json!({"file":file});
        for key in ["bytes", "total", "index", "count"] {
            data[key] = positive(&d[key]).unwrap_or_default().into()
        }
        out["download"] = data
    }
    Some(out)
}
pub(super) fn enabled() -> bool {
    executable(format!(
        "/etc/rc.d/S99{}",
        env_or("PROKOP_SERVICE_NAME", "prokop")
    ))
}
impl Ui<'_> {
    pub(super) fn starting(&self) -> bool {
        let Some(id) = process::Identity::load(env_or(
            "PROKOP_START_IN_PROGRESS_FILE",
            "/var/run/prokop/start.in-progress",
        )) else {
            return false;
        };
        let root = self.router.modules();
        let path = root.join("service/lifecycle.uc");
        if id.matches(
            "ucode",
            &[
                "ucode",
                "-L",
                &root.to_string_lossy(),
                &path.to_string_lossy(),
            ],
            false,
            false,
        ) {
            return true;
        }
        !id.ticks.is_empty()
            && ["start", "main"].iter().any(|op| {
                id.module(
                    self.router,
                    "service/lifecycle",
                    &path.to_string_lossy(),
                    op,
                    false,
                    false,
                )
            })
    }
    fn dns(&self) -> Result<(bool, bool, bool)> {
        let mut cursor = self.router.cursor()?;
        let configured = cursor
            .get("dhcp.@dnsmasq[0].server")?
            .contains(&dns_address());
        let complete = configured
            && cursor.get("dhcp.@dnsmasq[0].noresolv")? == "1"
            && cursor.get("dhcp.@dnsmasq[0].cachesize")? == "0";
        Ok((
            configured,
            complete,
            yes(&cursor.get(&format!("{}.settings.dont_touch_dhcp", uci::package()))?),
        ))
    }
    fn runtime_command(&self, op: &str) -> Command {
        self.module(
            STATE,
            &[
                op,
                &env_or("RT_TABLE_NAME", "prokop"),
                &env_or("NFT_TABLE_NAME", "ProkopTable"),
                &env_or("NFT_FAKEIP_MARK", "0x04000000"),
                &env_or("PROKOP_RUNTIME_STABLE_MIN_AGE", "2"),
            ],
        )
    }
    pub(super) fn running(&self) -> bool {
        execute(&mut self.runtime_command("prokop-stably-running")) == 0
    }
    pub(super) fn current(&self) -> Value {
        let actions = self.scan();
        let components = actions.items("component");
        let capabilities = self.capabilities(
            components
                .iter()
                .any(|v| v["running"] == true && v["component"] == "sing_box"),
        );
        let data = capture(&mut self.runtime_command("ui-runtime-state")).unwrap_or_default();
        let runtime: Value = serde_json::from_str(&data).unwrap_or_default();
        let running = runtime["prokop_running"] == true;
        let auto = enabled();
        let sb_running = running || runtime["sing_box_running"] == true;
        let sb_auto = executable("/etc/rc.d/S99sing-box");
        let request = if running {
            None
        } else {
            fs::read_to_string(stop_file()).ok()
        };
        let by = request
            .as_deref()
            .and_then(|s| s.lines().find_map(|l| l.strip_prefix("by=")));
        let user_stop = request.is_some() && matches!(by, None | Some("user"));
        let component_stop = matches!(by, Some("component" | "package"))
            && components.iter().any(|v| v["running"] == true);
        let status = if self.starting() {
            "starting"
        } else {
            match active(&actions["service"]).as_str() {
                "start" => "starting",
                "stop" => "stopping",
                "restart" => "restarting",
                "reload" => "reloading",
                _ if component_stop => "restarting",
                _ => status_text(running, auto),
            }
        };
        let (dns, complete, manual) = self.dns().unwrap_or_default();
        let stop = running
            || runtime.number("owned_sing_box_processes", 0) > 0
            || dns
            || quiet(
                "nft",
                &[
                    "-t",
                    "list",
                    "table",
                    "inet",
                    &env_or("NFT_TABLE_NAME", "ProkopTable"),
                ],
            );
        let state = json!({"service":{
          "prokop":{"running":running as u8,"enabled":auto as u8,"status":status,"dns_configured":dns as u8,
            "dns_complete":complete as u8,"dhcp_user_managed":manual as u8,"stopped_by_user":user_stop as u8,
            "not_started":(!running&&!exists(explicit())&&!user_stop) as u8,"restart_blocked":(runtime["process_conflict"]==true) as u8,"stop_available":stop as u8},
          "sing_box":{"running":sb_running as u8,"enabled":sb_auto as u8,"status":status_text(sb_running,sb_auto)}
        },"capabilities":capabilities,"actions":actions,"now":seconds()});
        let _ = replace(
            &self.root.join("current.json"),
            json_text(&state).as_bytes(),
            0o600,
        );
        state
    }
}
