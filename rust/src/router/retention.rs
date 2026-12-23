use super::*;
pub(super) const RESERVED: usize = 2;
pub(super) struct Limits {
    pub history: usize,
    pub snapshots: usize,
}
fn path() -> String {
    env_or("PROKOP_RETENTION_FILE", "/etc/prokop/retention.json")
}
impl Limits {
    pub fn load() -> Self {
        let v = bounded_json(path(), 4096);
        Self {
            history: v["history_limit"]
                .as_u64()
                .filter(|x| (20..=200).contains(x))
                .unwrap_or(50) as usize,
            snapshots: v["snapshot_limit"]
                .as_u64()
                .filter(|x| (6..=50).contains(x))
                .unwrap_or(20) as usize,
        }
    }
    pub fn view(&self) -> Value {
        json!({"history_limit":self.history,"snapshot_limit":self.snapshots,"manual_snapshot_limit":self.snapshots-RESERVED})
    }
}

impl Limits {
    pub fn parse(history: &str, snapshots: &str) -> Option<Self> {
        let count = |s: &str| (s.len() <= 4).then(|| decimal(s)).flatten();
        Some(Self {
            history: count(history).filter(|n| (20..=200).contains(n))? as usize,
            snapshots: count(snapshots).filter(|n| (6..=50).contains(n))? as usize,
        })
    }
    pub fn save(&self) -> io::Result<()> {
        let file = PathBuf::from(path());
        let data = json!({"history_limit":self.history,"snapshot_limit":self.snapshots});
        ensure_parent(&file)?;
        publish(
            &file,
            &file.with_extension(format!("{}.tmp", stamp())),
            format!("{}\n", json_text(&data)).as_bytes(),
            0o644,
            true,
        )
    }
}
