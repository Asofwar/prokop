//! Linux-only memory pass for tests/benchmark.sh. The sampler is outside the
//! measured tree. Short-lived processes and peaks between reads can be missed.
use std::{env, fs, io, process::Command, thread, time::Duration};

fn pss_kib(rollup: &str) -> io::Result<u64> {
    rollup
        .lines()
        .find_map(|line| line.strip_prefix("Pss:"))
        .and_then(|field| field.split_whitespace().next()?.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Pss in smaps_rollup"))
}

fn sample(pid: u32) -> io::Result<u64> {
    let rollup = fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))?;
    let mut sum = pss_kib(&rollup)?;
    // Read PSS once per address space, even if several threads spawn helpers.
    for task in fs::read_dir(format!("/proc/{pid}/task"))? {
        let children = fs::read_to_string(task?.path().join("children"))?;
        for child in children.split_whitespace() {
            let id = child.parse().map_err(|_| io::ErrorKind::InvalidData)?;
            sum += sample(id)?;
        }
    }
    Ok(sum)
}

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let label = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let command = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    // Fail before running the benchmark on systems without the required procfs files.
    sample(std::process::id())?;
    let mut child = Command::new(command).args(args).spawn()?;
    let mut peak = 0;
    let mut samples = 0;
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
            break;
        }
        match sample(child.id()) {
            Ok(kib) => {
                peak = peak.max(kib);
                samples += 1;
            }
            // A process exited mid-sample (ENOENT or ESRCH). Drop the partial sum.
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => {}
            Err(e) => {
                child.wait()?;
                return Err(e);
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    if peak == 0 {
        return Err(io::Error::other("no complete PSS samples"));
    }
    eprintln!("{} {peak} KiB {samples} samples", label.to_string_lossy());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_total_pss() {
        let input = "Rss: 999 kB\nPss:  512 kB\nPss_Anon: 128 kB\nSwapPss: 2 kB\n";
        assert_eq!(pss_kib(input).unwrap(), 512);
    }

    #[test]
    fn missing_pss_is_not_zero() {
        assert!(pss_kib("SwapPss: 0 kB\n").is_err());
    }
}
