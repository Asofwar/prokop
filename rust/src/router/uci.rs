//! A private, line-framed pipe to the existing OpenWrt UCI binding.
//! Keeping the original cursor alive matters for staged and concurrent edits.
use super::*;
use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdout};

pub(super) struct Cursor {
    child: Child,
    reader: BufReader<ChildStdout>,
}

impl Drop for Cursor {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}
impl Router {
    pub fn cursor(&self) -> Result<Cursor> {
        let root = if self.lib.join("core/cursor.uc").is_file() {
            self.lib.clone()
        } else {
            self.modules()
        };
        let mut child = self
            .binding()
            .arg("-L")
            .arg(&root)
            .arg(root.join("core/cursor.uc"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let reader = BufReader::new(child.stdout.take().ok_or_else(failed)?);
        Ok(Cursor { child, reader })
    }
}
impl Cursor {
    pub fn ask(&mut self, request: Value) -> Result<Value> {
        let pipe = self.child.stdin.as_mut().ok_or_else(failed)?;
        writeln!(pipe, "{request}")?;
        pipe.flush()?;
        let mut response = String::new();
        self.reader.read_line(&mut response)?;
        let mut data: Vec<Value> = serde_json::from_str(&response)
            .map_err(|_| Failure(1, "UCI adapter did not respond".into()))?;
        data.pop().ok_or_else(failed)
    }
    pub fn check(&mut self, request: Value) -> Result<bool> {
        Ok(self.ask(request)? == true)
    }
    pub fn get(&mut self, path: &str) -> Result<String> {
        Ok(text(&self.ask(json!(["get", path]))?))
    }
    pub fn exists(&mut self, path: &str) -> Result<bool> {
        self.check(json!(["exists", path]))
    }
    pub fn set(&mut self, path: &str, value: impl Into<Value>) -> Result<bool> {
        self.check(json!(["set", path, value.into()]))
    }
    pub fn delete(&mut self, path: &str) -> Result<bool> {
        self.check(json!(["delete", path]))
    }
    pub fn add_list(&mut self, path: &str, value: &str) -> Result<bool> {
        self.check(json!(["add_list", path, value]))
    }
    pub fn del_list(&mut self, path: &str, value: &str) -> Result<bool> {
        self.check(json!(["del_list", path, value]))
    }
}

pub(super) fn package() -> String {
    env_or("PROKOP_CONFIG_NAME", "prokop")
}
