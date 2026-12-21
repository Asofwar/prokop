//! Stop at safe transaction boundaries when interrupted.
use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[cfg(target_os = "linux")]
fn ignored_signals(status: &str) -> u64 {
    status
        .lines()
        .find_map(|line| u64::from_str_radix(line.strip_prefix("SigIgn:")?.trim(), 16).ok())
        .unwrap_or_default()
}

pub(super) struct Interrupt {
    flag: Arc<AtomicBool>,
}
impl Interrupt {
    pub fn new() -> Result<Self> {
        let flag = Arc::new(AtomicBool::new(false));
        #[cfg(target_os = "linux")]
        {
            use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
            // Keep the disposition inherited from nohup or the service manager.
            // An ignored signal is not a request to roll back a transaction.
            let ignored =
                ignored_signals(&fs::read_to_string("/proc/self/status").unwrap_or_default());
            for signal in [SIGTERM, SIGINT, SIGHUP] {
                if ignored & (1 << (signal - 1)) != 0 {
                    continue;
                }
                signal_hook::flag::register(signal, flag.clone())?;
            }
        }
        Ok(Self { flag })
    }
    pub fn stopped(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }
}

#[cfg(target_os = "linux")]
#[test]
fn inherited_ignore_mask_excludes_blocked_and_caught_signals() {
    let mask = ignored_signals(
        "SigBlk:\t000000000000FFFF\nSigIgn:\t0000000000004001\nSigCgt:\t0000000000000002",
    );
    assert_eq!(mask, 0x4001);
    assert_eq!(ignored_signals("SigIgn: invalid"), 0);
}
