//! Keep command interruption separate from service stop files. Only the
//! direct child of a waiting ucode dispatcher speaks its checkpoint protocol.
//! A killed launcher must never leave a live transaction behind it.
use super::*;
use std::{
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub(super) struct Interrupt {
    flag: Arc<AtomicBool>,
    dispatched: bool,
}
impl Interrupt {
    pub fn new() -> Result<Self> {
        let flag = Arc::new(AtomicBool::new(false));
        let id = env_or("PROKOP_RUST_PARENT", "");
        let parent = id
            .split_once(':')
            .filter(|(_, child)| *child == my_pid())
            .map(|(parent, _)| parent);
        #[cfg(target_os = "linux")]
        {
            use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
            if let Some(parent) = parent {
                use rustix::process::{set_parent_process_death_signal, Signal};
                set_parent_process_death_signal(Some(Signal::KILL)).map_err(|_| failed())?;
                require(process::stat_field(&my_pid(), 1).as_deref() == Some(parent))?;
            }
            for signal in [SIGTERM, SIGINT, SIGHUP] {
                signal_hook::flag::register(signal, flag.clone())?;
            }
        }
        Ok(Self {
            flag,
            dispatched: parent.is_some(),
        })
    }
    pub fn stopped(&self) -> bool {
        if self.dispatched && !self.flag.load(Ordering::Relaxed) {
            let mut answer = [0u8; 1];
            let ask = || -> io::Result<()> {
                let mut output = io::stdout().lock();
                output.write_all(b"prokop:cancel?\n")?;
                output.flush()
            };
            if ask().is_err() || io::stdin().read_exact(&mut answer).is_err() || answer != *b"0" {
                self.flag.store(true, Ordering::Relaxed);
            }
        }
        self.flag.load(Ordering::Relaxed)
    }
}
