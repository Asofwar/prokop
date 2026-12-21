use super::*;

const TABLE: &str = "ProkopTorrServerDirect";
const V4: &str = FAKEIP_IPV4;
const V6: &str = FAKEIP_IPV6;
#[derive(Default)]
pub(super) struct Processes {
    pub own: Vec<String>,
    pub other: bool,
    named: Vec<String>,
}

fn named(cmd: &str) -> bool {
    cmd.split(['\0', ' ']).any(|a| {
        process::base(a)
            .get(..10)
            .is_some_and(|s| s.eq_ignore_ascii_case("torrserver"))
    })
}
fn jail<'a>(exe: &str, cmd: &'a str) -> Option<&'a str> {
    if exe != env_or("PROKOP_UJAIL_BIN", "/sbin/ujail") {
        return None;
    }
    let mut args = cmd.split('\0');
    args.find(|a| *a == "--")?;
    args.next().filter(|a| named(a))
}
fn valid_group(s: &str) -> bool {
    let Some(path) = s.strip_prefix('/') else {
        return false;
    };
    path.contains('/')
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.@:-".contains(&b))
        })
}
fn enabled(router: &Router) -> bool {
    router
        .cursor()
        .and_then(|mut c| {
            c.get(&format!(
                "{}.settings.torrserver_direct_enabled",
                uci::package()
            ))
        })
        .is_ok_and(|v| v.trim() == "1")
}
fn group_match(cgroup: &str) -> String {
    let path = cgroup.trim_start_matches('/');
    format!(
        "socket cgroupv2 level {} \"{path}\"",
        path.split('/').count()
    )
}
fn mark() -> String {
    env_or("NFT_OUTBOUND_MARK", "0x08000000")
}
fn matches(data: &str, cgroup: &str) -> bool {
    let Some(want) = num(&mark()) else {
        return false;
    };
    valid_group(cgroup)
        && (data.contains("type route hook output priority mangle - 1")
            || data.contains("type route hook output priority -151"))
        && data.contains(&group_match(cgroup))
        && data.contains(&format!("ip daddr != {V4} "))
        && data.contains(&format!("ip6 daddr != {V6} "))
        && data
            .split("meta mark set ")
            .skip(1)
            .any(|s| s.split_ascii_whitespace().next().and_then(num) == Some(want))
        && data.contains("Prokop TorrServer Direct")
}
fn active(group: &str) -> bool {
    matches(
        &output("nft", &["list", "chain", "inet", TABLE, "output"]),
        group,
    )
}
fn remove_rule() {
    quiet("nft", &["delete", "table", "inet", TABLE]);
}
fn batch(group: &str) -> Result<String> {
    let mark = mark();
    require(valid_group(group) && num(&mark).is_some() && !mark.chars().any(char::is_whitespace))?;
    let entry = format!(
        "{} meta mark set {mark} counter comment \"Prokop TorrServer Direct\"\n",
        group_match(group)
    );
    Ok(format!("add table inet {TABLE}\ndelete table inet {TABLE}\nadd table inet {TABLE}\nadd chain inet {TABLE} output {{ type route hook output priority -151; policy accept; }}\nadd rule inet {TABLE} output ip daddr != {V4} {entry}add rule inet {TABLE} output ip6 daddr != {V6} {entry}"))
}
fn install(group: &str) -> Result<()> {
    let file = Temp::new()?;
    checked_file(&file.0, batch(group)?)?;
    require(quiet("nft", &["-f", &file.0]) && active(group))
}
fn exe(path: &Path) -> String {
    fs::read_link(path.join("exe"))
        .map(|p| {
            p.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_owned()
        })
        .unwrap_or_default()
}
impl Server {
    pub(super) fn processes(&self) -> Processes {
        let mut found = Processes::default();
        for p in fs::read_dir(&self.proc_dir).into_iter().flatten().flatten() {
            let pid = p.file_name().to_string_lossy().into_owned();
            if decimal(&pid).is_none() {
                continue;
            }
            let path = p.path();
            let cmd = read(path.join("cmdline"));
            let is_named = named(&cmd);
            let bin = exe(&path);
            if bin == self.bin {
                found.own.push(pid.clone())
            } else if is_named && jail(&bin, &cmd) != Some(self.bin.as_str()) {
                found.other = true
            }
            if is_named {
                found.named.push(pid)
            }
        }
        found.named.sort_unstable();
        found.own.sort_unstable();
        found
    }
    pub(super) fn listening(&self, pids: &[String]) -> bool {
        let root = Path::new(&self.proc_dir);
        let Ok(rows) = process::listeners(root, &[PORT]) else {
            return false;
        };
        if rows.is_empty() {
            return false;
        }
        let owned: std::collections::HashSet<_> = pids
            .iter()
            .flat_map(|pid| process::sockets(root, pid))
            .collect();
        rows.iter().all(|l| owned.contains(&l.inode))
    }
    fn group(&self, pid: &str) -> String {
        if pid.is_empty() {
            return String::new();
        }
        read(format!("{}/{pid}/cgroup", self.proc_dir))
            .lines()
            .find_map(|line| {
                let (nr, path) = line.split_once("::")?;
                (decimal(nr).is_some() && path.starts_with('/') && path.len() > 1)
                    .then(|| path.to_string())
            })
            .unwrap_or_default()
    }
    fn dedicated(&self, group: &str) -> bool {
        if !valid_group(group) {
            return false;
        }
        let list = read(format!(
            "{}{group}/cgroup.procs",
            env_or("PROKOP_CGROUP_DIR", "/sys/fs/cgroup")
        ));
        !list.trim().is_empty()
            && list.split_ascii_whitespace().all(|pid| {
                if decimal(pid).is_none() {
                    return false;
                }
                let dir = Path::new(&self.proc_dir).join(pid);
                let cmd = read(dir.join("cmdline"));
                named(&cmd) || jail(&exe(&dir), &cmd).is_some()
            })
    }
    pub(in crate::router) fn direct_info(&self, router: &Router) -> Value {
        self.direct_status(router, &self.processes())
    }
    pub(super) fn direct_status(&self, router: &Router, found: &Processes) -> Value {
        let pid = found.named.first().map_or("", String::as_str);
        let group = self.group(pid);
        let (on, available) = (enabled(router), self.dedicated(&group));
        json!({"running":i32::from(!pid.is_empty()),"pid":pid,"cgroup":group,
            "available":i32::from(available),"enabled":i32::from(on),"active":i32::from(on&&available&&active(&group))})
    }
    fn reconcile(&self, router: &Router, last: Option<&str>) -> Result<String> {
        if !enabled(router) {
            remove_rule();
            return Ok(String::new());
        }
        let found = self.processes();
        let group = self.group(found.named.first().ok_or_else(failed)?);
        require(self.dedicated(&group))?;
        if last != Some(group.as_str()) || !active(&group) {
            install(&group)?
        }
        Ok(group)
    }
}
pub(in crate::router) fn direct(router: &Router, args: &[&str]) -> Result<u8> {
    let s = Server::new();
    let cgroup = arg(args, 1);
    match arg(args, 0) {
        "status" | "" => println!("{}", json_text(&s.direct_info(router))),
        "batch" => print!("{}", batch(cgroup)?),
        "rule-output-active" => require(matches(&input(), cgroup))?,
        "remove" => remove_rule(),
        "reconcile" => {
            if let Err(e) = s.reconcile(router, None) {
                remove_rule();
                return Err(e);
            }
        }
        "worker" => {
            let mut last = String::new();
            loop {
                last = s.reconcile(router, Some(&last)).unwrap_or_else(|_| {
                    remove_rule();
                    String::new()
                });
                sleep_seconds(60);
            }
        }
        _ => return Ok(1),
    }
    Ok(0)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_non_dedicated_or_traversing_groups() {
        for bad in [
            "/services",
            "/services/..",
            "/services//torrserver",
            "/services/../init",
            "/x/\"",
        ] {
            assert!(batch(bad).is_err())
        }
        assert!(batch("/services/ts").is_ok())
    }
}
