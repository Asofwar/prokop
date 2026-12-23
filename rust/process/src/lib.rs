//! Unix syscall boundary for the router. Keep the application crate safe.
//! The callbacks run after fork. No allocation, logging, locks or environment access.
#![cfg(unix)]
#![deny(unsafe_op_in_unsafe_fn)]

use std::{io, os::unix::process::CommandExt, process::Command};

#[cfg(target_os = "linux")]
mod nft;
#[cfg(target_os = "linux")]
pub use nft::inet_table_confirmed;

/// Never interpret unsigned PID text as a group, all processes or init.
pub fn signal(pid: u32, name: &str) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 1 {
        return false;
    }
    let number = match name {
        "-0" => 0,
        "-HUP" => libc::SIGHUP,
        "-TERM" | "-15" => libc::SIGTERM,
        "-KILL" | "-9" => libc::SIGKILL,
        _ => return false,
    };
    // SAFETY: the pid is a single validated positive pid, with no pointer arguments.
    unsafe { libc::kill(pid, number) == 0 }
}

pub fn service_locked() -> bool {
    std::fs::read_link("/proc/self/fd/1000").is_ok()
}

/// rc.common keeps its flock while the parent runs. Never retain it across
/// background work. Only register this hook if the slot was occupied before
/// spawn, so we don't close Rust's private exec-error pipe by mistake.
pub fn release_service_lock(cmd: &mut Command) {
    if service_locked() {
        // SAFETY: close is async-signal-safe. The descriptor belongs to
        // rc.common, not the child. Linux releases it even on EINTR.
        unsafe {
            cmd.pre_exec(|| {
                libc::close(1000);
                Ok(())
            });
        }
    }
}

/// Bound the size of each output file. An error must prevent exec.
pub fn file_size(cmd: &mut Command, bytes: u64) {
    limit(cmd, bytes, true);
}

/// A provider may run with the inherited limit if the kernel refuses a raise.
pub fn open_files(cmd: &mut Command, count: u64) {
    limit(cmd, count, false);
}

fn limit(cmd: &mut Command, value: u64, required: bool) {
    let resource = if required {
        libc::RLIMIT_FSIZE
    } else {
        libc::RLIMIT_NOFILE
    };
    // SAFETY: only scalar values cross fork. Both limit fields are initialized.
    // pid 0 applies to this child only. Use the Linux syscall directly to
    // avoid any libc locking in the interval between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            #[cfg(target_os = "linux")]
            let rc = {
                let pair = libc::rlimit64 {
                    rlim_cur: value,
                    rlim_max: value,
                };
                libc::syscall(
                    libc::SYS_prlimit64,
                    0,
                    resource,
                    &pair,
                    std::ptr::null_mut::<libc::rlimit64>(),
                )
            };
            #[cfg(not(target_os = "linux"))]
            let rc = {
                let n = libc::rlim_t::try_from(value)
                    .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
                libc::setrlimit(
                    resource,
                    &libc::rlimit {
                        rlim_cur: n,
                        rlim_max: n,
                    },
                )
            };
            if rc != 0 && required {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn only_named_signals_to_individual_pids() {
        for pid in [0, 1, u32::MAX, i32::MAX as u32 + 1] {
            assert!(!signal(pid, "-0"));
        }
        assert!(!signal(std::process::id(), "-2"));
        assert!(signal(std::process::id(), "-0"));
    }

    #[test]
    fn only_the_child_receives_its_limits() {
        let before = std::fs::read("/proc/self/limits").unwrap();
        let mut child = Command::new("cat");
        child.arg("/proc/self/limits");
        file_size(&mut child, 8192);
        open_files(&mut child, 128);
        let result = child.output().unwrap();
        assert!(result.status.success());
        let text = String::from_utf8(result.stdout).unwrap();
        for (label, n) in [("Max file size", "8192"), ("Max open files", "128")] {
            let fields = text.lines().find_map(|l| l.strip_prefix(label)).unwrap();
            assert!(fields.split_whitespace().take(2).eq([n, n]));
        }
        assert_eq!(std::fs::read("/proc/self/limits").unwrap(), before);
    }
}
