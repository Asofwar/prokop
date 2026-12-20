//! Compare two generations without side effects. The lifecycle can use this
//! plan directly. Keep the tab-separated command for existing callers.
use super::*;
use std::collections::{BTreeMap, HashSet};

fn yes(v: &str) -> bool {
    matches!(v, "1" | "true")
}
struct Snapshot {
    format: String,
    signatures: [String; 11],
    sections: Option<String>,
    manual_dhcp: bool,
}
impl Snapshot {
    fn from_args(args: &[&str], old: bool) -> Self {
        let offset = if old { 1 } else { 14 };
        Self {
            format: String::new(),
            signatures: std::array::from_fn(|i| arg(args, i + offset).to_owned()),
            sections: if old {
                yes(arg(args, 12)).then(|| arg(args, 13).to_owned())
            } else {
                Some(arg(args, 25).to_owned())
            },
            manual_dhcp: !old && yes(arg(args, 26)),
        }
    }
    fn read(path: &str) -> Result<Self> {
        let data = fs::read_to_string(path).map_err(|_| invalid(""))?;
        let fields: BTreeMap<_, _> = data
            .lines()
            .map(|s| s.split_once('=').unwrap_or((s, "")))
            .collect();
        let get = |k: &str| fields.get(k).copied().unwrap_or_default();
        let mut signatures = std::array::from_fn(|i| get(state::FIELDS[i + 1]).to_owned());
        if signatures[0].is_empty() {
            signatures[0] = get("restart_signature").into();
        }
        Ok(Self {
            format: get("format").to_owned(),
            signatures,
            sections: fields
                .get("urltest_enabled_sections")
                .map(|s| s.to_string()),
            manual_dhcp: yes(get("dont_touch_dhcp")),
        })
    }
    fn added(&self, old: &Self) -> String {
        let Some(previous) = old.sections.as_deref() else {
            return String::new();
        };
        let names: HashSet<_> = previous.split_ascii_whitespace().collect();
        self.sections
            .as_deref()
            .unwrap_or_default()
            .split_ascii_whitespace()
            .filter(|s| !names.contains(s))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

const CHANGED: [&str; 11] = [
    "service_triggers",
    "dnsmasq",
    "sing_box",
    "nft",
    "zapret_queue",
    "zapret_runtime",
    "zapret2_queue",
    "zapret2_runtime",
    "byedpi_runtime",
    "list",
    "cron",
];

#[derive(Default, Clone)]
pub(super) struct Plan {
    pub changed: [bool; 11],
    pub urltests: String,
    pub sing_box: bool,
    pub nft: bool,
    pub zapret: bool,
    pub zapret2: bool,
    pub byedpi: bool,
    pub configure: bool,
    pub restore: bool,
    pub cron: bool,
    pub lists: bool,
    pub work: bool,
}
impl Plan {
    fn compare(old: Snapshot, new: Snapshot, context: [bool; 5]) -> Self {
        let [force, managed, lists, nft_lists, cache] = context;
        let mut changed = std::array::from_fn(|i| old.signatures[i] != new.signatures[i]);
        changed[2] |= cache;
        let [_, dns, config, table, q1, r1, q2, r2, byedpi, list, cron] = changed;
        let nft = table || q1 || q2;
        let zapret = q1 || r1;
        let zapret2 = q2 || r2;
        let configure = dns && !new.manual_dhcp;
        let restore = dns && new.manual_dhcp && managed;
        let other = nft || zapret || zapret2 || byedpi || configure || restore;
        let sing_box = config || q1 || q2 || (force && !other);
        let lists = (list && lists) || (nft && nft_lists);
        Self {
            changed,
            urltests: new.added(&old),
            sing_box,
            nft,
            zapret,
            zapret2,
            byedpi,
            configure,
            restore,
            cron,
            lists,
            work: other || sing_box || cron || lists,
        }
    }
    pub fn files(old: &str, new: &str, context: [bool; 5]) -> Result<Self> {
        let old = Snapshot::read(old)?;
        let new = Snapshot::read(new)?;
        if old.format.is_empty() || old.format != new.format {
            return Err(invalid(""));
        }
        Ok(Self::compare(old, new, context))
    }
    pub fn parse(data: &str) -> Self {
        let fields: BTreeMap<_, _> = data.lines().filter_map(|s| s.split_once('\t')).collect();
        let flag = |key: &str| fields.get(key) == Some(&"1");
        Self {
            changed: CHANGED.map(|name| flag(&format!("changed_{name}"))),
            sing_box: flag("needs_sing_box_reload"),
            nft: flag("needs_nft_rebuild"),
            zapret: flag("needs_zapret_restart"),
            zapret2: flag("needs_zapret2_restart"),
            byedpi: flag("needs_byedpi_restart"),
            configure: flag("needs_dnsmasq_configure"),
            restore: flag("needs_dnsmasq_restore"),
            cron: flag("needs_cron_refresh"),
            lists: flag("needs_list_update"),
            work: flag("has_work"),
            urltests: fields
                .get("urltest_new_enabled_sections")
                .copied()
                .unwrap_or_default()
                .to_owned(),
        }
    }
    fn emit(&self) {
        println!("urltest_new_enabled_sections\t{}", self.urltests);
        for i in [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 9] {
            println!("changed_{}\t{}", CHANGED[i], bit(self.changed[i]));
        }
        for (name, enabled) in [
            ("sing_box_reload", self.sing_box),
            ("nft_rebuild", self.nft),
            ("zapret_restart", self.zapret),
            ("zapret2_restart", self.zapret2),
            ("byedpi_restart", self.byedpi),
            ("dnsmasq_configure", self.configure),
            ("dnsmasq_restore", self.restore),
            ("cron_refresh", self.cron),
            ("list_update", self.lists),
        ] {
            println!("needs_{name}\t{}", bit(enabled));
        }
        println!("has_work\t{}", bit(self.work));
    }
}
pub(super) fn action(_router: &Router, args: &[&str]) -> Result<u8> {
    let context = |n| std::array::from_fn(|i| yes(arg(args, n + i)));
    let plan=match arg(args,0){
        "plan"=>Plan::compare(Snapshot::from_args(args,true),Snapshot::from_args(args,false),context(27)),
        "plan-state-files"=>Plan::files(arg(args,1),arg(args,2),context(3))?,
        _=>return Err(Failure(1,"Usage: service/reload.uc plan ...\n       service/reload.uc plan-state-files <previous-state> <current-state> <force-reload> <dnsmasq-managed-state> <list-update-sources> <nft-list-update-sources> <runtime-cache-needs-rebuild>".into()))
    };
    plan.emit();
    Ok(0)
}
