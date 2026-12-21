//! One invocation per sample. The controller never joins the measured cgroup.
//! Usage: measure OUTPUT PROGRAM [ARGS...]. Child stdout goes to OUTPUT.
#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use std::{
        env, fs,
        io::{self, ErrorKind},
        mem::MaybeUninit,
        os::{fd::AsRawFd, unix::process::CommandExt},
        path::PathBuf,
        process::Command,
        time::Instant,
    };

    let mut args = env::args_os().skip(1);
    let output = args.next().ok_or(ErrorKind::InvalidInput)?;
    let mut command = Command::new(args.next().ok_or(ErrorKind::InvalidInput)?);
    command.args(args).stdout(fs::File::create(output)?);
    let group = env::var_os("PROKOP_BENCH_CGROUP").map(PathBuf::from);
    if let Some(path) = &group {
        let procs = fs::OpenOptions::new()
            .write(true)
            .open(path.join("cgroup.procs"))?;
        // SAFETY: the closure keeps the fd open and only writes a static
        // byte after fork. In cgroup v2, PID 0 selects the calling task.
        unsafe {
            command.pre_exec(move || {
                if libc::write(procs.as_raw_fd(), b"0".as_ptr().cast(), 1) != 1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let start = Instant::now();
    let status = command.status()?;
    let elapsed = start.elapsed().as_micros();
    if !status.success() {
        return Err(io::Error::other(format!("worker returned {status}")));
    }
    let mut usage = MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the entire structure on success.
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_CHILDREN, usage.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        usage.assume_init()
    };
    let micros = |t: libc::timeval| t.tv_sec * 1_000_000 + t.tv_usec;
    let cpu = micros(usage.ru_utime) + micros(usage.ru_stime);
    let peak = match group {
        Some(path) => fs::read_to_string(path.join("memory.peak"))?,
        None => String::new(),
    };
    println!("{elapsed},{cpu},{},{}", usage.ru_maxrss, peak.trim());
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    panic!("Linux rusage is required");
}
