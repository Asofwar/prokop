//! A PID alone is never authority to signal a process. Validate the
//! supervisor, child command, start ticks and ancestry before a rollback.
use super::*;

fn running(pid: &str) -> bool {
    stat_field(pid, 0).is_some_and(|state| !matches!(state.as_str(), "Z" | "X"))
}
pub(super) fn live(id: &Identity) -> bool {
    !id.ticks.is_empty() && running(&id.pid) && ticks(&id.pid).as_deref() == Some(&id.ticks)
}
fn descendant(pid: &str, parent: &str) -> bool {
    let mut current = pid.to_owned();
    for _ in 0..16 {
        let Some(next) = stat_field(&current, 1) else {
            return false;
        };
        if next == parent {
            return true;
        }
        if next == "1" || next == current {
            return false;
        }
        current = next;
    }
    false
}
fn processes() -> impl Iterator<Item = String> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|s| process::valid_pid(s))
}
fn entries(dir: &Path) -> Result<BTreeMap<String, Identity>> {
    let mut entries = BTreeMap::new();
    if !dir.try_exists()? {
        return Ok(entries);
    }
    require(fs::symlink_metadata(dir)?.is_dir())?;
    for item in fs::read_dir(dir)? {
        let file = item?.path();
        if file.extension().is_none_or(|ext| ext != "pid") {
            continue;
        }
        let name = file
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|n| valid_name(n))
            .ok_or_else(failed)?;
        require(fs::symlink_metadata(&file)?.is_file())?;
        let id = Identity::load(file.as_path()).ok_or_else(failed)?;
        entries.insert(name.to_owned(), id);
    }
    Ok(entries)
}
pub(super) fn count(dir: &Path) -> usize {
    entries(dir)
        .unwrap_or_default()
        .values()
        .filter(|id| {
            if id.ticks.is_empty() {
                running(&id.pid)
            } else {
                live(id)
            }
        })
        .count()
}

impl Provider<'_> {
    fn command_line(&self, name: &str, id: &Identity, strict: bool) -> Option<Rule> {
        if strict && id.ticks.is_empty() {
            return None;
        }
        if !id.module(
            self.router,
            &self.module,
            &self.script(),
            "supervisor",
            false,
            false,
        ) {
            return None;
        }
        let args = argv(&id.pid);
        let [op, section, number, options, child] = args.get(args.len().checked_sub(5)?..)? else {
            return None;
        };
        if op != "supervisor" || section != name || Path::new(child) != self.child(name) {
            return None;
        }
        if !id.ticks.is_empty() && !live(id) {
            return None;
        }
        Some(Rule {
            name: name.to_owned(),
            number: number.parse().ok()?,
            options: options.clone(),
        })
    }
    fn matches_child(&self, id: &Identity) -> bool {
        let args = self.child_args();
        let prefix: Vec<_> = args.iter().map(String::as_str).collect();
        id.matches(&self.bin, &prefix, false, true)
    }
    // An administrator-supplied launcher may exec the provider. Accept
    // that image only as a recorded direct child of our live supervisor.
    fn launched_by(&self, child: &Identity, parent: &Identity) -> bool {
        use std::io::Read;
        let mut magic = [0; 2];
        fs::File::open(&self.bin)
            .and_then(|mut f| f.read_exact(&mut magic))
            .is_ok()
            && magic == *b"#!"
            && stat_field(&child.pid, 1).as_deref() == Some(&parent.pid)
            && live(child)
            && live(parent)
    }
    pub(super) fn ready(&self, name: &str, id: &Identity) -> bool {
        if !live(id) {
            return false;
        }
        let Some(child) = Identity::load(self.child(name)) else {
            return false;
        };
        live(&child)
            && descendant(&child.pid, &id.pid)
            && (self.matches_child(&child) || self.launched_by(&child, id))
    }
    pub(super) fn snapshot(&self, file: &Path) -> Result<()> {
        let parents = entries(&self.pid)?;
        let children = entries(&self.children)?;
        for (name, id) in &children {
            if running(&id.pid) {
                let parent = parents.get(name).ok_or_else(failed)?;
                require(running(&parent.pid) && descendant(&id.pid, &parent.pid))?;
            }
        }
        let mut data = Vec::new();
        for (name, id) in parents {
            if !running(&id.pid) {
                data.push(json!({"stale":name}));
                continue;
            }
            let rule = self.command_line(&name, &id, false).ok_or_else(failed)?;
            let args = if self.router.standalone() {
                json!([
                    env::current_exe()?,
                    "router-v1",
                    self.module,
                    self.router.modules(),
                    "supervisor",
                    name,
                    rule.number.to_string(),
                    rule.options,
                    self.child(&name)
                ])
            } else {
                json!([
                    "ucode",
                    "-L",
                    self.router.modules(),
                    self.script(),
                    "supervisor",
                    name,
                    rule.number.to_string(),
                    rule.options,
                    self.child(&name)
                ])
            };
            data.push(json!({"name":name,"args":args}));
        }
        private_json(file, &Value::Array(data))?;
        Ok(())
    }
    pub(super) fn preflight(&self, file: &Path) -> Result<Vec<Rule>> {
        let plan = read_json(file);
        let mut names = BTreeSet::new();
        let mut rules = Vec::new();
        for entry in plan.as_array().ok_or_else(failed)? {
            let name = entry["name"]
                .as_str()
                .filter(|s| valid_name(s))
                .ok_or_else(failed)?;
            require(entry.as_object().is_some_and(|m| m.len() == 2) && names.insert(name))?;
            let args = entry.items("args");
            require(
                args.len() == 9
                    && args
                        .iter()
                        .all(|v| v.as_str().is_some_and(|s| !s.contains('\0'))),
            )?;
            let args = strings(&entry["args"]);
            // A rollback may straddle an upgrade. Accept the old identity
            // as data only. Neither form is ever used as an executable argv.
            let native = args[1] == "router-v1"
                && args[2] == self.module
                && Path::new(&args[3]) == self.router.modules()
                && Path::new(&args[0]) == env::current_exe()?;
            let legacy = process::base(&args[0]) == "ucode"
                && args[1] == "-L"
                && Path::new(&args[2]) == self.router.modules()
                && args[3] == self.script();
            require(
                (native || legacy)
                    && args[4] == "supervisor"
                    && args[5] == name
                    && Path::new(&args[8]) == self.child(name),
            )?;
            let number = args[6].parse::<u16>().map_err(|_| failed())?;
            rules.push(Rule {
                name: name.to_owned(),
                number,
                options: args[7].clone(),
            });
        }
        Ok(rules)
    }
    // Older versions wrote just the child's PID. Upgrade it only while
    // both processes and their relationship can be checked together.
    fn identify(
        &self,
        parents: &BTreeMap<String, Identity>,
        strict: bool,
    ) -> Result<Vec<Identity>> {
        let mut owned = Vec::new();
        for (name, id) in parents {
            if !running(&id.pid) {
                continue;
            }
            if self.command_line(name, id, true).is_some() {
                owned.push(id.clone());
            } else if strict {
                return Err(failed());
            }
        }
        let supervisors = owned.len();
        for (name, mut id) in entries(&self.children)? {
            if !running(&id.pid) {
                continue;
            }
            let parent = parents.get(&name).filter(|p| {
                owned[..supervisors].iter().any(|s| s.pid == p.pid)
                    && descendant(&id.pid, &p.pid)
                    && live(p)
            });
            let recorded = !id.ticks.is_empty();
            if !recorded && parent.is_some() {
                id.ticks = ticks(&id.pid).unwrap_or_default();
            }
            if (self.matches_child(&id) && (parent.is_some() || !strict))
                || (recorded && parent.is_some_and(|p| self.launched_by(&id, p)))
            {
                owned.push(id);
            } else if strict {
                return Err(failed());
            }
        }
        self.discover(&mut owned, supervisors);
        Ok(owned)
    }
    fn discover(&self, owned: &mut Vec<Identity>, count: usize) {
        if count == 0 {
            return;
        }
        // Catch the short window after spawn and before the child PID
        // reached disk, including the shell wrapper used by 2.x.
        for pid in processes() {
            if owned.iter().any(|p| p.pid == pid)
                || process::base(&process::executable(&pid)).trim_end_matches(" (deleted)")
                    != process::base(&self.bin)
            {
                continue;
            }
            let Some(start) = ticks(&pid) else {
                continue;
            };
            let child = Identity { pid, ticks: start };
            if self.matches_child(&child)
                && owned[..count]
                    .iter()
                    .any(|p| descendant(&child.pid, &p.pid) && live(p))
            {
                owned.push(child);
            }
        }
    }
    pub(super) fn cleanup_launch(&self, launched: &[(&String, Identity)]) {
        let mut group: Vec<_> = launched
            .iter()
            .map(|(_, id)| id.clone())
            .filter(live)
            .collect();
        let count = group.len();
        self.discover(&mut group, count);
        let _ = terminate(&group);
        for (name, id) in launched {
            unlink_own(&self.parent(name), id);
            let path = self.child(name);
            if let Some(id) = Identity::load(&path).filter(|id| !live(id)) {
                unlink_own(&path, &id);
            }
        }
    }
    pub(super) fn stop(&self, strict: bool) -> Result<()> {
        let parents = entries(&self.pid)?;
        let children = entries(&self.children)?;
        let group = self.identify(&parents, strict)?;
        terminate(&group)?;
        for (name, id) in parents {
            unlink_own(&self.parent(&name), &id);
        }
        for (name, id) in children {
            unlink_own(&self.child(&name), &id);
        }
        if !strict {
            self.clean_legacy();
            for dir in [&self.pid, &self.children, &self.logs] {
                if dir == &self.logs {
                    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
                        if matches!(
                            e.path().extension().and_then(|s| s.to_str()),
                            Some("log" | "restarts")
                        ) {
                            remove_file(e.path());
                        }
                    }
                }
                let _ = fs::remove_dir(dir);
            }
            let hosts = self.config.s("hostlist_dir");
            if !hosts.is_empty() {
                remove_tree(hosts);
            }
        }
        Ok(())
    }
    fn clean_legacy(&self) {
        let legacy = self.config.s("legacy_runtime_base");
        if self.kind != "zapret" || legacy.is_empty() {
            return;
        }
        let path = format!("{legacy}/nfq/nfqws");
        let resolved = resolved(Path::new(&path));
        for pid in processes() {
            let Some(start) = ticks(&pid) else {
                continue;
            };
            if Path::new(process::executable(&pid).trim_end_matches(" (deleted)")) != resolved {
                continue;
            }
            let args = argv(&pid);
            if arg_owned(&args, 0) != path {
                continue;
            }
            let queue = arg_owned(&args, 1);
            if queue.strip_prefix("--qnum=").and_then(decimal).is_none() {
                continue;
            }
            let id = Identity { pid, ticks: start };
            id.signal(&path, &[&path, queue], false, "-TERM");
        }
        remove_tree(legacy);
    }
}
fn arg_owned(args: &[String], i: usize) -> &str {
    args.get(i).map_or("", String::as_str)
}
fn resolved(path: &Path) -> PathBuf {
    for parent in path.ancestors() {
        if let Ok(real) = parent.canonicalize() {
            let suffix = path.strip_prefix(parent).unwrap_or(Path::new(""));
            return if suffix.as_os_str().is_empty() {
                real
            } else {
                real.join(suffix)
            };
        }
    }
    path.to_owned()
}
fn unlink_own(path: &Path, owner: &Identity) {
    if Identity::load(path).is_some_and(|id| id.pid == owner.pid && id.ticks == owner.ticks) {
        remove_file(path);
    }
}
fn terminate(group: &[Identity]) -> Result<()> {
    for signal in ["-TERM", "-KILL"] {
        for id in group {
            if live(id) && !process::signal_pid(&id.pid, signal) && live(id) {
                return Err(failed());
            }
        }
        if supervisor::poll(1, || !group.iter().any(live)) {
            return Ok(());
        }
    }
    Err(failed())
}
