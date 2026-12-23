use super::*;
use std::cell::RefCell;

#[derive(Default)]
pub(super) struct Progress {
    file: String,
    value: RefCell<Value>,
}

impl Progress {
    pub fn begin(&mut self, component: &str, action: &str, stage: &str) {
        self.file = env_or("PROKOP_COMPONENT_ACTION_PROGRESS_FILE", "");
        if self.file.is_empty() {
            return;
        }
        self.value.replace(json!({"format":1,"component":component,"action":action,"stage":"","stages":[],"download":null,
            "outcome":"","started_at":now().as_secs(),"updated_at":null}));
        self.stage(stage);
    }
    pub fn active(&self) -> bool {
        !self.file.is_empty()
    }
    pub fn preparing(&self) -> bool {
        self.value.borrow()["stage"] == "prepare"
    }
    fn save(&self, data: &mut Value) {
        data["updated_at"] = now().as_secs().into();
        let _ = private_json(&self.file, data);
    }
    fn end(data: &mut Value, at: u64) {
        if let Some(item) = array(&mut data["stages"]).last_mut() {
            if item["finished_at"].is_null() {
                item["finished_at"] = item.number("started_at", 0).max(at as i64).into();
            }
        }
    }
    pub fn stage(&self, stage: &str) {
        if !self.active() {
            return;
        }
        let mut v = self.value.borrow_mut();
        if v["stage"] == stage || v["stage"] == "rollback" {
            return;
        }
        let at = now().as_secs();
        Self::end(&mut v, at);
        let list = array(&mut v["stages"]);
        if list.len() >= 32 {
            list.remove(0);
        }
        list.push(json!({"id":stage,"started_at":at,"finished_at":null}));
        v["stage"] = stage.into();
        v["download"] = Value::Null;
        self.save(&mut v);
    }
    pub fn enter(&self, stage: &str) {
        if !self.preparing() {
            self.stage(stage);
        }
    }
    pub fn download(&self, name: &str, bytes: u64, total: u64, index: usize, count: usize) {
        if !self.active() {
            return;
        }
        let mut v = self.value.borrow_mut();
        let file: String = process::base(name.split(['?', '#']).next().unwrap_or_default())
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect();
        v["download"] =
            json!({"file":file,"bytes":bytes,"total":total,"index":index,"count":count});
        self.save(&mut v);
    }
    pub fn finish(&self, ok: bool) {
        if !self.active() {
            return;
        }
        let mut v = self.value.borrow_mut();
        if v["outcome"] != "" {
            return;
        }
        Self::end(&mut v, now().as_secs());
        v["outcome"] = if ok { "done" } else { "failed" }.into();
        self.save(&mut v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_keeps_a_single_rollback_stage_and_the_original_failure() {
        let path = env::temp_dir().join(format!(
            "prokop-progress-{}-{}",
            std::process::id(),
            now().as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let file = path.join("progress");
        let progress = Progress {
            file: file.to_string_lossy().into_owned(),
            value: RefCell::new(json!({"stages":[],"outcome":""})),
        };
        for stage in ["resolve", "install", "rollback", "download", "restart"] {
            progress.stage(stage);
        }
        progress.finish(false);
        progress.finish(true);
        let report = read_json(&file);
        fs::remove_file(file).unwrap();
        fs::remove_dir(path).unwrap();
        let stages: Vec<_> = report["stages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(stages, ["resolve", "install", "rollback"]);
        assert_eq!(report["outcome"], "failed");
    }
}
