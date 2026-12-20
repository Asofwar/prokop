//! The old package is an independent oracle only in the comparison build.
use super::*;

fn compare(operation: &str, request: &Value) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../prokop/files/usr/lib");
    let router = Router::native(root.to_str().unwrap());
    let mut command = Command::new("ucode")
        .arg("-L")
        .arg(&root)
        .arg(root.join("core/router.uc"))
        .arg(operation)
        .env("PROKOP_RUST_CORE", "off")
        .env("PROKOP_VERSION", env!("CARGO_PKG_VERSION"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = command
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes());
    let output = command.wait_with_output().unwrap();
    assert!(output.status.success(), "{operation} {request}");
    let mut expected: Value = serde_json::from_slice(&output.stdout).unwrap();
    // Only the 2.x provider needs the filesystem paths of its scripts.
    if operation == "provider" && request["kind"] != "byedpi" {
        let kind = request.s("kind");
        for action in ["runtime", "check"] {
            let key = format!("{action}_path");
            assert_eq!(
                expected[&key],
                format!("/usr/lib/prokop/providers/{kind}/{action}.uc")
            );
            remove(&mut expected, &key);
        }
    }
    let actual = data(&router, operation, request).unwrap();
    assert_eq!(actual, expected, "{operation} {request}");
}

#[test]
fn tables_and_provider_defaults() {
    for operation in [
        "constants",
        "migration-tables",
        "autotune-templates",
        "service-template",
        "catalog",
        "list-sources",
        "native-sections",
    ] {
        compare(operation, &json!({}));
    }
    for kind in ["zapret", "zapret2", "byedpi"] {
        compare(
            "provider",
            &json!({"kind":kind,"sections":true,"lib":"/usr/lib/prokop"}),
        );
    }
}

#[test]
fn section_views() {
    let temp = TempDir::new("/tmp/prokop-schema").unwrap();
    let fixture = temp.0.join("input.json");
    let rows = json!({
        "settings":{"intercept_client_dns":"auto","nfqws_first_packets":"1","dns_server":["9.9.9.9"]},
        "section":[
            {".name":"native","action":"connection","dns_mode":"native","interfaces":["awg0"],
                "domain_suffix":["example.org"],"source_ip_cidr":["192.0.2.5","02:00:00:00:00:01"],
                "rule_set":["https://example.org/a.srs"]},
            {".name":"mixed","action":"connection","urltest_enabled":"1","interfaces":["wg0","wg1"],
                "interface_settings":"{\"wg1\":{\"domain_resolver_enabled\":false}}","domain_resolver_enabled":"1",
                "subscription_url":["https://example.test/sub"],"domain":["example.net"],"kill_switch":"1"},
            {".name":"disabled","action":"connection","enabled":"0","dns_mode":"native"},
            {".name":"filtered","action":"block","domain":["example.com"],"excluded_source_ip_cidr":["192.0.2.0/24"]},
            {".name":"rules","action":"zapret","community_lists":["youtube","discord"]}
        ],
        "subscription_url":[{".name":"feed","section":"mixed","url":"https://example.test/alt","enabled":"1"}],
        "dhcp_dnsmasq":{"port":"53","server":["9.9.9.9"]},
        "runtime":{"mwan3_active":false}
    });
    private_json(&fixture, &rows).unwrap();
    for (name, mut request) in [
        ("settings", json!({})),
        ("settings", json!({"validation":true})),
        ("subscriptions", json!({})),
        ("network", json!({})),
        ("network", json!({"updates":true})),
        ("network", json!({"state":true})),
        ("network", json!({"section":"native","privacy":true})),
    ] {
        request["fixture"] = json!(fixture);
        compare(name, &request);
    }
}

#[test]
fn public_cli_and_removal_permissions() {
    // Evaluate only the legacy data declarations. Never run the old CLI
    // or perform the operations in the table (including full removal).
    let source = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../prokop/files/usr/bin/prokop"),
    )
    .unwrap();
    let table = source
        .split_once("let commands = ")
        .unwrap()
        .1
        .split_once(";\n")
        .unwrap()
        .0;
    let permissions = source
        .split_once("const ALLOWED_DURING_FULL_UNINSTALL = ")
        .unwrap()
        .1
        .split_once(";\n")
        .unwrap()
        .0;
    let script = format!("print(sprintf(\"%J\", [{table}, {permissions}]));");
    let out = Command::new("ucode")
        .args(["-e", &script])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let legacy: Value = serde_json::from_slice(&out.stdout).unwrap();
    let entries = legacy[0].as_object().unwrap();
    let allowed = legacy[1].as_array().unwrap();
    assert_eq!(entries.len(), commands::COMMANDS.len());
    for &(name, module, op, argc, read) in commands::COMMANDS {
        assert_eq!(
            entries.get(name),
            Some(&json!([format!("{module}.uc"), op, argc])),
            "{name}"
        );
        assert_eq!(allowed.contains(&json!(name)), read, "{name}");
    }
}
