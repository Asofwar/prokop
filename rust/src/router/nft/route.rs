//! Table 105 can have aliases. Remove only our fwmark rule and never
//! flush the route while a different policy rule still refers to it.
use super::*;

const TABLE: &str = "105";
const PRIORITY: &str = "105";

struct Routes<'a> {
    program: &'a str,
    table: &'a str,
    mark: &'a str,
    registry: String,
}

impl Routes<'_> {
    fn register(&self) -> io::Result<()> {
        let data = read(&self.registry);
        let legacy = Path::new(&env_or("PROKOP_LEGACY_FORKOP_ROOT", "/"))
            .join("etc/init.d/forkop")
            .exists();
        let mut lines = Vec::new();
        let mut own = false;
        for line in data.split_terminator('\n') {
            let mut fields = line.split_ascii_whitespace();
            if fields.next() == Some(TABLE) {
                let name = fields.next();
                if !legacy && name == Some("forkop") {
                    continue;
                }
                if name == Some(self.table) {
                    if own {
                        continue;
                    }
                    own = true;
                }
            }
            lines.push(line);
        }
        if own && lines.len() == data.split_terminator('\n').count() {
            return Ok(());
        }
        let entry = format!("{TABLE} {}", self.table);
        if !own {
            lines.push(&entry);
        }
        durable(&self.registry, lines.join("\n") + "\n", 0o644)
    }

    fn names(&self) -> Vec<String> {
        let mut names = vec![TABLE.to_owned(), self.table.to_owned()];
        let files = fs::read_dir(format!("{}.d", self.registry))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|s| s == "conf"));
        for file in std::iter::once(PathBuf::from(&self.registry)).chain(files) {
            for line in read(file).lines() {
                let mut fields = line.split_ascii_whitespace();
                if fields.next() == Some(TABLE) {
                    if let Some(name) = fields.next() {
                        names.push(name.to_owned());
                    }
                }
            }
        }
        names
    }

    fn route(&self, six: bool) -> bool {
        let args = if six {
            vec!["-6", "route", "list", "table", self.table]
        } else {
            vec!["route", "list", "table", self.table]
        };
        output(self.program, &args).lines().any(|s| {
            let line = s.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
            if six {
                (line.contains("local ::") || line.contains("local default"))
                    && line.contains(" dev lo")
            } else {
                line.contains("local default dev lo scope host")
            }
        })
    }

    fn marking(&self, six: bool, foreign: bool) -> bool {
        let names = self.names();
        let expected = num(self.mark);
        let mut cmd = command(
            self.program,
            &[if six { "-6" } else { "-4" }, "rule", "list"],
        );
        if !foreign {
            cmd.stderr(Stdio::inherit());
        }
        let Some(rules) = capture(&mut cmd) else {
            // If the kernel couldn't enumerate a shared table, don't flush it.
            return foreign;
        };
        rules.lines().any(|line| {
            let words: Vec<_> = line.split_ascii_whitespace().collect();
            if !words
                .windows(2)
                .any(|p| p[0] == "lookup" && names.iter().any(|s| s == p[1]))
            {
                return false;
            }
            let own = words.first() == Some(&"105:")
                && expected.is_some()
                && words.windows(2).any(|p| {
                    p[0] == "fwmark"
                        && p[1]
                            .split_once('/')
                            .is_some_and(|(m, mask)| num(m) == expected && num(mask) == expected)
                });
            if foreign {
                !own
            } else {
                own && words.get(1..3) == Some(&["from", "all"])
            }
        })
    }

    fn change_rule(&self, six: bool, op: &str) -> bool {
        run(
            self.program,
            &[
                if six { "-6" } else { "-4" },
                "rule",
                op,
                "fwmark",
                &format!("{0}/{0}", self.mark),
                "table",
                self.table,
                "priority",
                PRIORITY,
            ],
        )
    }
    fn ensure(&self) -> bool {
        if self.register().is_err() {
            log("fatal", "Failed to update route table registry. Aborted.");
            return false;
        }
        let with_v6 = ipv6_available();
        let families = if with_v6 {
            &[false, true][..]
        } else {
            &[false][..]
        };
        for &six in families {
            let ip = if six { "IPv6" } else { "IPv4" };
            if self.route(six) {
                log("debug", &format!("{ip} TPROXY route already exists"));
                continue;
            }
            log("debug", &format!("Added {ip} TPROXY route"));
            let args = if six {
                vec![
                    "-6", "route", "add", "local", "::/0", "dev", "lo", "table", self.table,
                ]
            } else {
                vec![
                    "route",
                    "add",
                    "local",
                    "0.0.0.0/0",
                    "dev",
                    "lo",
                    "table",
                    self.table,
                ]
            };
            if !run(self.program, &args) && !self.route(six) {
                log(
                    "fatal",
                    &format!("Failed to add {ip} route for tproxy. Aborted."),
                );
                return false;
            }
        }
        if !with_v6 {
            log("debug", "IPv6 is disabled: no IPv6 TPROXY route and rule");
        }
        for &six in families {
            let ip = if six { "IPv6" } else { "IPv4" };
            if self.marking(six, false) {
                log("debug", &format!("{ip} TPROXY marking rule already exists"));
                continue;
            }
            log("debug", &format!("Creating {ip} TPROXY marking rule"));
            if !self.change_rule(six, "add") && !self.marking(six, false) {
                log(
                    "fatal",
                    &format!("Failed to create {ip} marking rule. Aborted."),
                );
                return false;
            }
        }
        true
    }
    fn remove(&self) -> bool {
        let mut ok = true;
        for six in [false, true] {
            if self.marking(six, false) {
                ok &= self.change_rule(six, "del");
            }
            if !self.route(six) {
                continue;
            }
            if self.marking(six, true) {
                let family = if six { 6 } else { 4 };
                log("debug",&format!("IPv{family} TPROXY table {TABLE} is used by another program's rule; its route stays"));
                continue;
            }
            ok &= if six {
                run(self.program, &["-6", "route", "flush", "table", self.table])
            } else {
                run(self.program, &["route", "flush", "table", self.table])
            };
        }
        ok
    }
}

pub(super) fn action(mode: &str, args: &[&str]) -> bool {
    let ip = ip_command::resolve();
    if mode == "ensure-tproxy-route-rule" {
        if let Err(reason) = ip.check() {
            log("fatal", &reason);
            return false;
        }
    } else if mode == "remove-tproxy-route-rule" && ip.path().is_none() {
        log(
            "warn",
            &format!("{} Prokop's routing rule stays in place.", ip.describe()),
        );
        return false;
    }
    let r = Routes {
        program: ip.path().unwrap_or("ip"),
        table: arg(args, 0),
        mark: arg(args, 1),
        registry: if !arg(args, 2).is_empty() {
            arg(args, 2).to_owned()
        } else {
            env_or("PROKOP_RT_TABLES", "/etc/iproute2/rt_tables")
        },
    };
    let routes = || r.route(false) && (!ipv6_available() || r.route(true));
    let rules = || r.marking(false, false) && (!ipv6_available() || r.marking(true, false));
    match mode {
        "ensure-tproxy-route-rule" => r.ensure(),
        "remove-tproxy-route-rule" => r.remove(),
        "tproxy-route-present" => routes(),
        "tproxy-route4-present" => r.route(false),
        "tproxy-route6-present" => r.route(true),
        "tproxy-marking-rule-present" => rules(),
        "tproxy-marking-rule4-present" => r.marking(false, false),
        "tproxy-marking-rule6-present" => r.marking(true, false),
        "tproxy-route-rule-present" => routes() && rules(),
        _ => false,
    }
}
