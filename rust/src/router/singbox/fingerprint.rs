//! Reuse a restart precheck only when it was offline and every input and
//! every generated or referenced file still has the same fingerprint.
use super::*;
use std::os::unix::fs::MetadataExt;
const FORMAT: &str = "1";
type Entries = Vec<(String, Option<String>)>;

fn stamp(path: &str, st: &fs::Metadata) -> String {
    format!(
        "stat:{path}:{}:{}:{}:{}",
        st.ino(),
        st.len(),
        st.mtime(),
        st.ctime()
    )
}

fn collect(
    path: &Path,
    entries: &mut Entries,
    recursive: bool,
    depth: usize,
    stat_only: bool,
) -> Result<()> {
    let name = path.to_str().ok_or_else(failed)?.to_owned();
    let Ok(st) = fs::metadata(path) else {
        entries.push((name, Some("missing".into())));
        return Ok(());
    };
    let readable = !["/proc", "/dev", "/sys"]
        .iter()
        .any(|s| path.starts_with(s));
    if st.is_file() && readable {
        let value = stat_only.then(|| stamp(&name, &st));
        entries.push((name, value));
    } else if st.is_dir() && recursive && readable {
        require(depth <= 8)?;
        let mut paths = fs::read_dir(path)?
            .map(|e| e.map(|f| f.path()))
            .collect::<io::Result<Vec<_>>>()?;
        paths.sort();
        entries.push((name, Some("directory".into())));
        for p in paths {
            collect(&p, entries, true, depth + 1, stat_only)?;
        }
    } else {
        let kind = if st.is_dir() {
            "directory"
        } else if st.is_file() {
            "file"
        } else {
            "special"
        };
        entries.push((name, Some(kind.into())));
    }
    Ok(())
}

fn hash(entries: &mut Entries) -> Result<()> {
    let pending: Vec<_> = entries
        .iter()
        .enumerate()
        .filter(|(_, (_, v))| v.is_none())
        .map(|(i, _)| i)
        .collect();
    for group in pending.chunks(64) {
        let mut args = vec!["--"];
        args.extend(group.iter().map(|&i| entries[i].0.as_str()));
        let reply = output("md5sum", &args);
        let mut lines = reply.lines();
        for &i in group {
            let line = lines.next().ok_or_else(failed)?;
            let (digest, path) = line.split_once("  ").ok_or_else(failed)?;
            require(
                path == entries[i].0
                    && digest.len() == 32
                    && digest.bytes().all(|c| c.is_ascii_hexdigit()),
            )?;
            entries[i].1 = Some(digest.to_owned());
        }
        require(lines.next().is_none())?;
    }
    Ok(())
}

fn paths(value: &Value, out: &mut Vec<String>, key: &str, config: bool) {
    match value {
        Value::Object(o) => {
            for (k, v) in o {
                if (config && k != "experimental") || (!config && !k.starts_with('.')) {
                    paths(v, out, k, config);
                }
            }
        }
        Value::Array(a) => {
            for v in a {
                paths(v, out, key, config);
            }
        }
        Value::String(s) if !config || key.ends_with("path") => {
            for name in s.split(|c: char| !config && (c.is_ascii_whitespace() || c == ',')) {
                if name.len() > 1 && name.starts_with('/') && !out.iter().any(|p| p == name) {
                    out.push(name.to_owned());
                }
            }
        }
        _ => {}
    }
}

pub(super) fn inputs(router: &Router, args: &[String]) -> Result<String> {
    let mut db = router.cursor()?;
    let pkg = uci::package();
    let mut uci = Vec::new();
    let mut names = Vec::new();
    let mut files = Vec::new();
    for name in strings(&db.ask(json!(["all_sections", pkg]))?) {
        let section = db.ask(json!(["get_all", pkg, name]))?;
        paths(&section, &mut names, "", false);
        uci.push(section);
    }
    require(!uci.is_empty())?;
    let settings = db.ask(json!(["get_all", pkg, "settings"]))?;
    let exe = which("sing-box")
        .and_then(|p| Some(stamp(p.to_str()?, &fs::metadata(&p).ok()?)))
        .unwrap_or_default();
    let mut environment = env::vars_os()
        .map(|(k, v)| {
            Ok((
                k.into_string().map_err(|_| failed())?,
                v.into_string().map_err(|_| failed())?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    environment.sort();
    collect(&router.modules(), &mut files, true, 0, true)?;
    let vars = cache_env(router);
    let rules = env_or("PROKOP_RULESET_CACHE_DIR", "/etc/prokop/ruleset-cache");
    for tree in [
        stage::section_dir(),
        vars["TMP_SUBSCRIPTION_FOLDER"].clone(),
        vars["TMP_RULESET_FOLDER"].clone(),
        vars["PROKOP_SUBSCRIPTION_LINKS_DIR"].clone(),
        vars["PROKOP_SUBSCRIPTION_METADATA_DIR"].clone(),
        vars["PROKOP_OUTBOUND_METADATA_DIR"].clone(),
        vars["PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR"].clone(),
        rules.clone(),
        env_or("PROKOP_PERSISTENT_LIST_CACHE_DIR", "/etc/prokop/list-cache"),
        env_or(
            "PROKOP_RULESET_RUNTIME_CACHE_DIR",
            "/tmp/sing-box/ruleset-cache",
        ),
    ] {
        collect(Path::new(&tree), &mut files, true, 0, false)?;
    }
    let values = [
        settings.s("config_path"),
        vars["PROKOP_RUNTIME_CACHE_FORMAT_FILE"].clone(),
        vars["PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_FORMAT_FILE"].clone(),
        env_or(
            "PROKOP_RULESET_CACHE_MANIFEST",
            &format!("{rules}/manifest.json"),
        ),
        env_or(
            "PROKOP_RULESET_RUNTIME_MANIFEST",
            "/var/run/prokop/ruleset-cache-runtime.json",
        ),
        env_or(
            "PROKOP_DNS_FAILOVER_STATE_FILE",
            "/var/run/prokop/dns-failover.json",
        ),
        env_or(
            "PROKOP_URLTEST_SEED_FILE",
            &state_dir().join("urltest-seed").to_string_lossy(),
        ),
        service::variant_path(),
        service::version_path(),
    ];
    for path in values.iter().chain(&names).filter(|s| !s.is_empty()) {
        collect(Path::new(path), &mut files, false, 0, false)?;
    }
    hash(&mut files)?;
    // The worker itself is an input, even when installed outside the ucode tree.
    let core = env::current_exe()?;
    let stamp = stamp(core.to_str().ok_or_else(failed)?, &core.metadata()?);
    let data = json!({"format":FORMAT,"generator":args,"env":environment,"uci":uci,"ipv6":ipv6_available(),"sing_box":exe,"core":stamp,"files":files});
    hash_data(&json_text(&data))
}
fn contents(path: &str) -> Result<Value> {
    let config = read_json(path);
    require(config.is_object())?;
    let mut files = vec![];
    collect(Path::new(path), &mut files, false, 0, false)?;
    require(files.first().is_some_and(|v| v.1.is_none()))?;
    collect(Path::new(&stage::cache(path)), &mut files, true, 0, false)?;
    let mut names = vec![];
    paths(&config, &mut names, "", true);
    for name in names {
        collect(Path::new(&name), &mut files, false, 0, false)?;
    }
    hash(&mut files)?;
    Ok(json!(files))
}

pub(super) fn record(path: &str, inputs: &str) -> Result<()> {
    let data = json!({"format":FORMAT,"inputs":inputs,"contents":contents(path)?});
    private_json(format!("{path}.fingerprint"), &data)?;
    Ok(())
}
pub(super) fn matches(path: &str, inputs: &str) -> bool {
    let info = read_json(format!("{path}.fingerprint"));
    !inputs.is_empty()
        && info["format"] == FORMAT
        && info["inputs"] == inputs
        && contents(path).is_ok_and(|v| v == info["contents"])
}
