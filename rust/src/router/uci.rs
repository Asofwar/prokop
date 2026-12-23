//! Each operation owns its libuci contexts and, optionally, one isolated
//! file edit. No command line, shell quoting, JSON protocol or helper process.
use super::*;
use prokop_uci::Package;
use std::collections::HashMap;
mod fixture;
mod session;
use fixture::Flat;
use session::Edit;

pub(super) fn package() -> String {
    env_or("PROKOP_CONFIG_NAME", "prokop")
}

/// Refuse a private replacement if another session has uncommitted changes.
/// Treat an unreadable delta path as pending, never as proof that it is clean.
pub(super) fn pending(name: &str, dir: &str) -> bool {
    let root = env_or(dir, &env_or("PROKOP_UCI_SAVEDIR", "/tmp/.uci"));
    match fs::metadata(Path::new(&root).join(name)) {
        Ok(m) => !m.is_file() || m.len() != 0,
        Err(err) => err.kind() != io::ErrorKind::NotFound,
    }
}

fn stringify(v: &Value) -> String {
    if v.is_array() {
        strings(v).join(" ")
    } else {
        text(v)
    }
}

enum Data {
    Uci(Package),
    Flat(Flat),
}

impl Data {
    fn get(&mut self, path: &str) -> Option<Value> {
        match self {
            Self::Uci(p) => p.get(path),
            Self::Flat(p) => p.get(path),
        }
    }
    fn put(&mut self, path: &str, next: Option<&Value>) -> bool {
        match self {
            Self::Flat(p) => {
                p.set(path, next);
                true
            }
            Self::Uci(p) => match next {
                None => p.remove(path),
                Some(Value::Array(values)) => {
                    (p.get(path).is_none() || p.remove(path))
                        && values.iter().all(|v| p.append(path, &text(v)))
                }
                Some(value) => p.set(path, &text(value)),
            },
        }
    }
    fn flush_fixture(&self) -> Result<()> {
        if let Self::Flat(p) = self {
            p.save()?
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Cursor {
    packages: HashMap<String, Data>,
    directory: Option<PathBuf>,
    fixture: Option<PathBuf>,
    edit: Option<Edit>,
    pub conflict: bool,
}

impl Router {
    pub fn cursor(&self) -> Result<Cursor> {
        let path = |k| env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        Ok(Cursor {
            directory: path("PROKOP_UCI_CONFIG_DIR"),
            fixture: path("PROKOP_UCI_STATE_FILE"),
            ..Cursor::default()
        })
    }
}

impl Cursor {
    fn data(&mut self, name: &str) -> Option<&mut Data> {
        if !self.packages.contains_key(name) {
            let data = match &self.fixture {
                Some(file) => Data::Flat(Flat::read(file.clone(), name)),
                None => Data::Uci(Package::load(name, self.directory.as_deref())?),
            };
            self.packages.insert(name.to_owned(), data);
        }
        self.packages.get_mut(name)
    }

    pub fn load(&mut self, name: &str) -> bool {
        self.data(name).is_some()
    }
    pub fn refresh(&mut self, name: &str) {
        self.packages.remove(name);
    }
    pub fn rows(&mut self, name: &str, kind: Option<&str>) -> Vec<Value> {
        match self.data(name) {
            Some(Data::Uci(p)) => p.rows(kind),
            Some(Data::Flat(p)) => p.sections(kind),
            None => Vec::new(),
        }
    }
    pub fn sections(&mut self, name: &str, kind: &str) -> Value {
        Value::Array(self.rows(name, Some(kind)))
    }
    pub fn section(&mut self, name: &str, id: &str) -> Value {
        match self.data(name) {
            Some(Data::Uci(p)) => p.section(id),
            Some(Data::Flat(p)) => p.section(id),
            None => None,
        }
        .unwrap_or_default()
    }
    pub fn add(&mut self, name: &str, kind: &str) -> Result<String> {
        match self.data(name) {
            Some(Data::Uci(p)) => p.add(kind).ok_or_else(failed),
            Some(Data::Flat(p)) => {
                let id = p.add(kind);
                p.save()?;
                Ok(id)
            }
            None => Err(failed()),
        }
    }
    pub fn rename(&mut self, path: &str, to: &str) -> Result<bool> {
        let (name, key) = path.split_once('.').ok_or_else(failed)?;
        let Some(p) = self.data(name) else {
            return Ok(false);
        };
        let ok = match p {
            Data::Uci(p) => p.rename(key, to),
            Data::Flat(p) => p.rename(key, to),
        };
        if ok {
            p.flush_fixture()?
        }
        Ok(ok)
    }
    pub fn commit(&mut self, name: &str) -> bool {
        // The standalone migration commit command may only have deltas
        // staged by the previous process, with no local calls to set().
        if !self.load(name) {
            return false;
        }
        match self.packages.remove(name) {
            Some(Data::Uci(p)) => p.commit(),
            Some(Data::Flat(_)) => fixture::log("commit", name),
            None => false,
        }
    }

    fn editing(&self, name: &str) -> bool {
        self.edit.as_ref().is_some_and(|e| e.name == name)
    }
    fn value(&mut self, path: &str) -> Option<Value> {
        let (name, key) = path.split_once('.')?;
        if let Some(edit) = self.edit.as_mut().filter(|e| e.name == name) {
            edit.data.get(key)
        } else {
            self.data(name)?.get(key)
        }
    }
    pub fn get(&mut self, path: &str) -> Result<String> {
        Ok(self.value(path).as_ref().map(stringify).unwrap_or_default())
    }
    pub fn exists(&mut self, path: &str) -> Result<bool> {
        Ok(self.value(path).is_some())
    }

    fn put(&mut self, path: &str, next: Option<&Value>) -> Result<bool> {
        let (name, key) = path.split_once('.').ok_or_else(failed)?;
        if let Some(edit) = self.edit.as_mut().filter(|e| e.name == name) {
            let ok = edit.data.put(key, next);
            edit.changed |= ok;
            edit.failed |= !ok;
            return Ok(ok);
        }
        let Some(data) = self.data(name) else {
            return Ok(false);
        };
        let ok = data.put(key, next);
        if ok {
            data.flush_fixture()?
        }
        Ok(ok)
    }
    pub fn set(&mut self, path: &str, value: impl Into<Value>) -> Result<bool> {
        let value = value.into();
        let (name, _) = path.split_once('.').ok_or_else(failed)?;
        if self.editing(name) {
            if value.as_array().is_some_and(Vec::is_empty) || value == "" {
                return self.delete(path);
            }
            if let Some(current) = self.value(path) {
                let matches = if value.is_array() {
                    current == value || (current.is_string() && words(&current) == strings(&value))
                } else {
                    stringify(&current) == text(&value)
                };
                if matches {
                    return Ok(true);
                }
            }
        }
        self.put(path, Some(&value))
    }
    pub fn delete(&mut self, path: &str) -> Result<bool> {
        if !self.exists(path)? {
            // Deleting an absent option is idempotent, but an unresolved
            // anonymous selector means we did not address the requested row.
            if let Some((section, _)) = path.rsplit_once('.') {
                if section
                    .split_once('.')
                    .is_some_and(|(_, id)| id.starts_with('@'))
                {
                    return self.exists(section);
                }
            }
            return Ok(true);
        }
        self.put(path, None)
    }
    pub fn add_list(&mut self, path: &str, value: &str) -> Result<bool> {
        let mut list = words(&self.value(path).unwrap_or_default());
        list.push(value.into());
        self.put(path, Some(&json!(list)))
    }
    pub fn del_list(&mut self, path: &str, value: &str) -> Result<bool> {
        let mut list = words(&self.value(path).unwrap_or_default());
        let len = list.len();
        list.retain(|item| item != value);
        if list.len() == len {
            return Ok(false);
        }
        if list.is_empty() {
            self.delete(path)
        } else {
            self.put(path, Some(&json!(list)))
        }
    }

    pub fn open(&mut self, name: &str, file: &str) -> bool {
        if self.edit.is_some() {
            return false;
        }
        self.conflict = false;
        self.edit = Edit::open(name, file, self.fixture.as_ref());
        self.edit.is_some()
    }
    pub fn changed(&self) -> bool {
        self.edit.as_ref().is_some_and(|e| e.changed)
    }
    pub fn save_verified(&mut self, verify: impl FnOnce() -> bool) -> Result<bool> {
        let edit = self.edit.take().ok_or_else(failed)?;
        let name = edit.name.clone();
        let result = edit.verified(verify);
        self.refresh(&name);
        Ok(result?)
    }
    pub fn save(&mut self) -> bool {
        self.finish(None)
    }
    fn finish(&mut self, option: Option<&str>) -> bool {
        let Some(mut edit) = self.edit.take() else {
            return false;
        };
        let saved = edit.save(&mut self.conflict, option).unwrap_or(false);
        if saved {
            self.refresh(&edit.name)
        }
        saved
    }
    pub fn remove_if(&mut self, file: &str, path: &str, values: &[&str]) -> Result<bool> {
        let (name, _) = path.split_once('.').ok_or_else(failed)?;
        for _ in 0..5 {
            require(self.open(name, file))?;
            if !values.contains(&self.get(path)?.as_str()) {
                self.edit = None;
                return Ok(false);
            }
            if self.delete(path)? && self.save() {
                return Ok(true);
            }
            require(self.conflict)?;
        }
        Err(failed())
    }
    pub fn set_if_empty(&mut self, file: &str, path: &str, value: &str) -> Result<bool> {
        let (name, _) = path.split_once('.').ok_or_else(failed)?;
        for _ in 0..5 {
            require(self.open(name, file))?;
            if !self.get(path)?.trim().is_empty() {
                self.edit = None;
                self.refresh(name);
                return Ok(false);
            }
            require(self.set(path, value)? && self.get(path)? == value)?;
            if self.finish(Some(path)) {
                return Ok(true);
            }
            require(self.conflict)?;
        }
        Err(failed())
    }
}

pub(super) fn words(value: &Value) -> Vec<String> {
    if value.is_array() {
        strings(value)
    } else {
        text(value)
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(test)]
mod tests;
