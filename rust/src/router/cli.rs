//! Public /usr/bin/prokop contract: positional padding and arity, aliases,
//! exit status and the read-only subset allowed during full removal.
use super::*;
use commands::COMMANDS;
use std::os::unix::process::CommandExt;

fn removing() -> bool {
    let dir = PathBuf::from(env_or(
        "PROKOP_FULL_UNINSTALL_LOCK",
        "/var/run/prokop/full-uninstall.lock",
    ));
    let Ok(lock) = fs::symlink_metadata(&dir) else {
        return false;
    };
    if !lock.is_dir() {
        return false;
    }
    let text = read(dir.join("pid"));
    let pid = text.trim();
    if !process::valid_pid(pid) {
        return lock
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() < 60);
    }
    let args = process::argv(pid);
    args.iter().any(|s| s.contains("full-uninstall"))
        || args
            .windows(2)
            .any(|w| w[0].ends_with("/worker.sh") && w[1] == "worker")
}

pub(super) fn uninstall(router: &Router, args: &[&str]) -> Result<u8> {
    require(arg(args, 0) == "start")?;
    Ok(execute(
        Command::new("sh")
            .arg(router.modules().join("full-uninstall.sh"))
            .arg("start"),
    ))
}

pub(crate) fn run(argv: &[OsString]) -> ExitCode {
    let Some(args) = argv.iter().map(|a| a.to_str()).collect::<Option<Vec<_>>>() else {
        return ExitCode::from(2);
    };
    let name = arg(&args, 0);
    let Some(&(_, module, op, count, allowed)) = COMMANDS.iter().find(|row| row.0 == name) else {
        print!(
            "Usage: {} COMMAND\n\n{}",
            prokop_bin(),
            include_str!("usage.txt")
        );
        return ExitCode::FAILURE;
    };
    if !allowed && !(name == "clash_api" && arg(&args, 1).starts_with("get_")) && removing() {
        eprintln!("Prokop full removal is in progress");
        return ExitCode::FAILURE;
    }
    let lib = env_or("PROKOP_LIB", "/usr/lib/prokop");
    let mut rest = vec![op];
    rest.extend((1..=count).map(|i| arg(&args, i)));
    let router = Router::native(&lib);
    // PID file owners and writes tracked by full-uninstall.sh need
    // canonical worker argv before the first lock. Preserve the PID
    // so init, LuCI and removal can identify the operation via /proc.
    if matches!(
        module,
        "service/lifecycle"
            | "components/updates"
            | "autotune/manager"
            | "config/snapshots"
            | "config/urltest_override"
            | "autotune/apply"
            | "autotune/isolation"
            | "service/ui"
    ) {
        let err = router.module(module, &rest).exec();
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    execute_handler(&router, module, &rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_commands_have_handlers() {
        let mut names = std::collections::HashSet::new();
        for &(name, module, ..) in COMMANDS {
            assert!(names.insert(name) && supported(module), "{name}: {module}");
        }
        assert_eq!(names.len(), 124);
    }
}
