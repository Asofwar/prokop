use super::*;
fn view(name: &str, args: &Value) -> Value {
    data(&Router::native("/usr/lib/prokop"), name, args).unwrap()
}

#[test]
fn built_in_tables() {
    let blank = json!({});
    assert!(view("constants", &blank)["PROKOP_CONFIG"].is_string());
    assert_eq!(
        view("migration-tables", &blank)["defaults"]["urltest_default_idle_timeout"],
        "30m"
    );
    assert!(!view("autotune-templates", &blank)
        .items("entries")
        .is_empty());
    assert!(view("service-template", &blank)
        .as_str()
        .unwrap()
        .contains("procd"));
    assert_eq!(
        view("catalog", &blank)["prokop"],
        json!(["check_update", "install"])
    );
    assert!(view("list-sources", &blank)["github"].is_string());
    for kind in ["zapret", "zapret2", "byedpi"] {
        let provider = view("provider", &json!({"kind":kind,"sections":true}));
        assert!(provider["sections"].is_array());
        assert!(provider["settings"].is_object());
        assert!(provider["provider_bin"].is_string());
    }
}

#[test]
fn preserve_validation_inputs_and_reduce_generator_memory() {
    let temp = TempDir::new("/tmp/prokop-matchers").unwrap();
    let path = temp.0.join("fixture.json");
    private_json(&path,&json!({"settings":{"log_level":"error"},"section":[
 {".name":"skip","enabled":"0","action":"block","domain_suffix":["disabled.test"]},
 {".name":"ordinary","action":"block","domain_suffix":[".A-B.test","full:Exact.TEST","bad-","a\u{0000}bad","пример.рф"]},
 {".name":"filtered","action":"block","domain":"example.test keyword:ABC regex:^site",
  "ip_cidr_text":"192.0.2.0/24","source_ip_cidr":["192.0.2.5","AA:BB:CC:DD:EE:01"],
  "excluded_source_ip_cidr":["192.0.2.8","aa-bb-cc-dd-ee-02"]}]})).unwrap();
    let settings = view("settings", &json!({"fixture":path}));
    let sections = settings.items("sections");
    assert_eq!(sections.len(), 2);
    assert!(sections[0].get("domain_suffix").is_none());
    let expected =
        json!({"domain":["exact.test"],"domain_suffix":[".a-b.test","xn--e1afmkfd.xn--p1ai"]});
    assert_eq!(sections[0]["__inputs"]["domains"], expected);
    assert!(sections[0]["__inputs"].get("devices").is_none());
    assert!(sections[1].get("domain").is_none() && sections[1].get("ip_cidr_text").is_none());
    assert_eq!(sections[1]["__inputs"]["has_dns_matchers"], true);
    assert_eq!(
        sections[1]["__inputs"]["devices"]["source_ip_cidr"]["ips"],
        json!(["192.0.2.5"])
    );
    let original = view("settings", &json!({"fixture":path,"validation":true}));
    let raw = original.items("sections");
    assert_eq!(raw.len(), 3);
    assert_eq!(raw[1]["domain_suffix"][0], ".A-B.test");
    assert_eq!(raw[2]["ip_cidr_text"], "192.0.2.0/24");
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
        let result = view(name, &request);
        assert!(result["settings"].is_object(), "{name}");
        let sections = result.items("sections");
        assert!(sections.iter().any(|s| s[".name"] == "native"), "{name}");
        if name == "settings" {
            assert_eq!(sections.len(), if request.on("validation") { 5 } else { 4 });
            assert_eq!(sections[0]["dns_mode"], "native");
        }
        if name == "network" {
            // A section-specific view omits the other rule with the kill switch.
            assert_eq!(
                result["settings"]["__intercept"],
                request.get("section").is_none()
            );
        }
    }
}

#[test]
fn dns_interception_accounts_for_enabled_connections_and_address_families() {
    let protected = json!({"action":"vpn","kill_switch":"1"});
    let normal = json!({"action":"connection"});
    let automatic = json!({"intercept_client_dns":"auto"});
    for row in [
        &normal,
        &json!({"action":"vpn","enabled":"0","kill_switch":"1"}),
        &json!({"action":"dns","kill_switch":"1"}),
    ] {
        assert!(!conditions::intercept(
            &automatic,
            std::slice::from_ref(row)
        ));
    }
    assert!(conditions::intercept(
        &automatic,
        &[normal.clone(), protected.clone()]
    ));
    assert!(conditions::intercept(
        &json!({"intercept_client_dns":"1"}),
        &[normal]
    ));
    for mode in [
        json!({}),
        json!({"intercept_client_dns":"0"}),
        json!({"intercept_client_dns":"bogus"}),
    ] {
        assert!(!conditions::intercept(
            &mode,
            std::slice::from_ref(&protected)
        ));
    }
    let raw = json!({"intercept_client_dns_exclude":["185.10.20.30","10.0.0.0/8","2001:DB8::/32","junk","1.2.3.4/33"]});
    assert_eq!(
        conditions::exclusions(&raw),
        json!({"v4":["185.10.20.30","10.0.0.0/8"],"v6":["2001:db8::/32"]})
    );
    assert_eq!(
        conditions::exclusions(&json!({"intercept_client_dns_exclude":"192.168.1.5 fd00::1"})),
        json!({"v4":["192.168.1.5"],"v6":["fd00::1"]})
    );
    for name in ["br-lan", "lan+guest", "wg0:1", "lan@1", "wg*"] {
        assert!(nft::valid_iface(name), "{name}");
    }
    for name in [
        "",
        "*",
        ".",
        "..",
        "br lan",
        "a/b",
        "w*g",
        "abcdefghijklmnop",
    ] {
        assert!(!nft::valid_iface(name), "{name}");
    }
}
