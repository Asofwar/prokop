//! Flat fixtures shared by the legacy differential tests. Production uses
//! libuci; this hook is enabled only by PROKOP_UCI_STATE_FILE.
use super::*;

pub(super) struct Flat {
    path: PathBuf,
    prefix: String,
    rows: Vec<(String, String)>,
}

impl Flat {
    pub fn read(path: PathBuf, name: &str) -> Self {
        let prefix = format!("{name}.");
        let rows = read(&path)
            .lines()
            .filter_map(|line| {
                let (key, value) = line.strip_prefix(&prefix)?.split_once('=')?;
                Some((key.to_owned(), value.to_owned()))
            })
            .collect();
        Self { path, prefix, rows }
    }
    pub fn get(&self, path: &str) -> Option<Value> {
        self.rows
            .iter()
            .find(|(k, _)| k == path)
            .map(|(_, v)| json!(v))
            .or_else(|| {
                self.rows
                    .iter()
                    .any(|(k, _)| k.strip_prefix(path).is_some_and(|s| s.starts_with('.')))
                    .then(|| json!(""))
            })
    }
    pub fn section(&self, name: &str) -> Option<Value> {
        let mut row = Value::Null;
        if let Some(kind) = self.get(name).filter(|k| k != "") {
            row = json!({".name":name,".type":kind});
        }
        let prefix = format!("{name}.");
        for (key, v) in &self.rows {
            if let Some(opt) = key.strip_prefix(&prefix) {
                row[opt] = json!(v)
            }
        }
        row.is_object().then_some(row)
    }
    pub fn sections(&self, kind: Option<&str>) -> Vec<Value> {
        self.rows
            .iter()
            .filter(|(name, v)| !name.contains('.') && kind.is_none_or(|k| k == v))
            .filter_map(|(name, _)| self.section(name))
            .collect()
    }
    pub fn set(&mut self, path: &str, value: Option<&Value>) {
        let prefix = format!("{path}.");
        self.rows
            .retain(|(k, _)| k != path && (value.is_some() || !k.starts_with(&prefix)));
        if let Some(v) = value {
            self.rows.push((path.into(), stringify(v)));
        }
    }
    pub fn add(&mut self, kind: &str) -> String {
        let name = (1..)
            .map(|i| format!("cfg{i:06x}"))
            .find(|k| self.get(k).is_none())
            .unwrap();
        self.rows.push((name.clone(), kind.into()));
        name
    }
    pub fn rename(&mut self, from: &str, to: &str) -> bool {
        if to.is_empty() || self.get(from).is_none() || self.get(to).is_some() {
            return false;
        }
        for (key, _) in &mut self.rows {
            if let Some(tail) = key
                .strip_prefix(from)
                .filter(|s| s.is_empty() || s.starts_with('.'))
            {
                *key = format!("{to}{tail}");
            }
        }
        true
    }
    pub fn save(&self) -> io::Result<()> {
        let mut data = String::new();
        for line in read(&self.path)
            .lines()
            .filter(|s| !s.is_empty() && !s.starts_with(&self.prefix))
        {
            data.push_str(line);
            data.push('\n');
        }
        for (k, v) in &self.rows {
            data.push_str(&format!("{}{k}={v}\n", self.prefix))
        }
        fs::write(&self.path, data)
    }
}

pub(super) fn log(action: &str, path: &str) -> bool {
    let Some(file) = env::var_os("PROKOP_UCI_LOG_FILE").filter(|s| !s.is_empty()) else {
        return true;
    };
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(file)
        .and_then(|mut f| writeln!(f, "{action} {path}"))
        .is_ok()
}
