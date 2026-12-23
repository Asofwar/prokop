use super::*;

pub(super) struct Nft {
    pub table: String,
    pub rendered: Option<String>,
    pub(super) path: String,
    pub verdict: Option<String>,
}

impl Nft {
    pub fn new(table: &str) -> Self {
        Self {
            table: table.to_owned(),
            rendered: None,
            path: env_or("PROKOP_NFT_BATCH_FILE", ""),
            verdict: None,
        }
    }

    // Only known mutation verbs come here. Probes always query the live table.
    pub fn emit(&mut self, op: &str, kind: &str, fields: &[&str]) -> Result<()> {
        let mut args = vec![op, kind, "inet", self.table.as_str()];
        args.extend(fields);
        if let Some(text) = &mut self.rendered {
            text.push_str(&args.join(" "));
            text.push('\n');
        } else if !self.path.is_empty() {
            require(env_or("PROKOP_NFT_CANDIDATE_FAIL_PHASE", "") != "prepare")?;
            let mut batch = OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(&self.path)?;
            let line = args.join(" ") + "\n";
            let size = batch.metadata()?.len();
            batch.write_all(line.as_bytes())?;
            batch.flush()?;
            require(batch.metadata()?.len() == size + line.len() as u64)?;
        } else {
            require(run("nft", &args))?;
        }
        Ok(())
    }
    pub fn create(&mut self) -> Result<()> {
        self.emit("add", "table", &[])
    }
    pub fn chain(&mut self, name: &str, definition: &str) -> Result<()> {
        self.emit("add", "chain", &[name, definition])
    }
    pub fn set(&mut self, name: &str, definition: &str) -> Result<()> {
        self.emit("add", "set", &[name, definition])
    }
    pub fn interval(&mut self, name: &str, kind: &str) -> Result<()> {
        self.set(
            name,
            &format!("{{ type {kind}; flags interval; auto-merge; }}"),
        )
    }
    pub fn mac(&mut self, name: &str) -> Result<()> {
        self.set(name, "{ type ether_addr; }")
    }
    pub fn elements(&mut self, name: &str, items: &str) -> Result<()> {
        self.emit("add", "element", &[name, &format!("{{ {items} }}")])
    }
    pub fn rule(&mut self, chain: &str, rule: &str) -> Result<()> {
        self.rule_op("add", chain, rule)
    }
    pub fn rule_op(&mut self, op: &str, chain: &str, rule: &str) -> Result<()> {
        let mut fields = vec![chain];
        fields.extend(rule.split_ascii_whitespace());
        self.emit(op, "rule", &fields)
    }
}

impl Nft {
    pub fn grouped(&mut self, chain: &str, start: &str, group: &str, end: &str) -> Result<()> {
        let mut fields = vec![chain];
        fields.extend(start.split_ascii_whitespace());
        fields.push(group);
        fields.extend(end.split_ascii_whitespace());
        self.emit("add", "rule", &fields)
    }
}
