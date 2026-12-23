#!/usr/bin/env bash
set -euo pipefail

# Optional integration check with an installed, stock sing-box. No router,
# Internet connection, external DNS or proxy account is needed.
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export PROKOP_LIB="$ROOT/rust/src/router"
SING_BOX="$(command -v sing-box || true)"
uv run --no-project python - "$ROOT" "$SING_BOX" <<'PY'
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

root = Path(sys.argv[1])
lib = Path(os.environ["PROKOP_LIB"])
binary = os.getenv("PROKOP_TEST_SING_BOX") or sys.argv[2]
version = "1.14.6"
if binary:
    binary = str(Path(binary).resolve())
    version = subprocess.check_output([binary, "version"], text=True).splitlines()[0].split()[2]

claude = {"anthropic.com", "claude.ai", "claude.com", "claudeusercontent.com"}
codex = {"openai.com", "chatgpt.com", "oaistatic.com", "oaiusercontent.com", "oaistatsig.com", "cdn.openaimerge.com"}
proxy = dict(type="socks", tag="remote", server="127.0.0.1", server_port=1080, version="5")
settings = {".name": "settings", ".type": "settings", "dns_server": ["192.0.2.1"],
            "bootstrap_dns_server": ["192.0.2.1"], "yacd_secret_key": "local-test-secret",
            "intercept_client_dns": "auto", "disable_quic": "0", "exclude_bittorrent": "1"}
ai = {".name": "ai", ".type": "section", "action": "connection", "ai_privacy": "both",
      "kill_switch": "yes", "outbound_jsons": [json.dumps(proxy)],
      "mixed_proxy_enabled": "1", "mixed_proxy_port": "2081"}
bypass = {".name": "rest", ".type": "section", "action": "bypass", "domain_suffix": ["com"]}

def run(module, *args, fails=False):
    result = subprocess.run([os.environ["PROKOP_RUST_CORE"], "router-v1", module, lib, *args], capture_output=True, text=True)
    if fails:
        assert result.returncode != 0 and "AI privacy" in result.stdout + result.stderr, result
        assert "secret-marker" not in result.stdout + result.stderr, result
    else:
        assert result.returncode == 0, result
    return result.stdout

def check(work, sections, global_options=settings, deferred="", invalid=False, bad_graph=False, dnsmasq=None):
    path = work / "fixture.json"
    path.write_text(json.dumps(dict(settings=global_options, section=sections, dhcp_dnsmasq=dnsmasq)))
    config = work / "generated.json"
    if not bad_graph:
        run("config/validator", "validate-runtime-fixture", path, "{}", fails=invalid)
    run("singbox/generator", "generate-config-fixture", path, config, "127.0.0.1",
        "0", "1", deferred, version, fails=invalid or bad_graph)
    if invalid or bad_graph:
        return None
    if binary:
        subprocess.run([binary, "check", "-c", config], check=True)
    return json.loads(config.read_text())

def signature(work):
    return run("service/state", "sing-box-signature-body-fixture", work / "fixture.json")

def matches(config, group, name):
    return [r for r in config[group]["rules"] if name in r.get("domain_suffix", [])]

with TemporaryDirectory() as tmp:
    work = Path(tmp)
    os.environ["TMP_SUBSCRIPTION_FOLDER"] = tmp
    os.environ["PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR"] = tmp + "/cache"
    config = check(work, [ai, bypass])
    dns = config["dns"]["rules"]
    routes = config["route"]["rules"]
    assert dns[0]["server"] == "fakeip-server" and dns[0]["query_type"] == ["A", "AAAA"]
    assert dns[1]["action"] == "reject" and "query_type" not in dns[1]
    for entry in (dns[0], dns[1], routes[4], routes[5]):
        assert set(entry["domain_suffix"]) == claude | codex, entry
    assert routes[4]["action"] == "reject" and routes[4]["network"] == "udp"
    assert routes[5]["outbound"] == "ai-out" and set(routes[5]["inbound"]) == {"tproxy-in", "tproxy6-in"}
    assert any(r.get("outbound") == "bypass-out" for r in routes[6:])
    assert any(r.get("inbound") == "ai-mixed-in" and r["outbound"] == "ai-out" for r in routes)
    offline = work / "blocked"
    run("killswitch/runtime", "render-dns-fixture", work / "generated.json", "ai", offline)
    for domain in claude | codex:
        assert f"server=/{domain}/" in offline.read_text().splitlines()
    if binary:
        subprocess.run([sys.executable, root / "tests/helpers/ai_privacy_loopback.py",
                        binary, work / "generated.json"], check=True, timeout=30)

    signatures = set()
    for mode, expected in [("claude", claude), ("codex", codex), ("both", claude | codex), ("off", set())]:
        config = check(work, [dict(ai, ai_privacy=mode, mixed_proxy_enabled="0")])
        assert not any(i["type"] == "mixed" for i in config["inbounds"])
        for domain in claude | codex:
            assert bool(matches(config, "dns", domain)) == (domain in expected)
            assert bool(matches(config, "route", domain)) == (domain in expected)
        signatures.add(signature(work))
    assert len(signatures) == 4
    empty = dict(ai, mixed_proxy_enabled="0")
    del empty["ai_privacy"]
    check(work, [empty])
    assert signature(work) in signatures and ".ai_privacy]" not in signature(work)

    # Each service can have its own selector. A general condition of the
    # first section cannot steal a name from the second one's profile.
    second = dict(ai, ai_privacy="codex", mixed_proxy_enabled="0")
    second[".name"] = "second"
    config = check(work, [dict(ai, ai_privacy="claude", domain="openai.com"), second])
    assert matches(config, "route", "openai.com")[1]["outbound"] == "second-out"
    assert matches(config, "route", "claude.ai")[1]["outbound"] == "ai-out"

    manual = dict(ai, selector_proxy_links=["socks5://192.0.2.1:1080"])
    del manual["outbound_jsons"]
    check(work, [manual])
    sub_url = "https://example.net/sub"
    subscription = dict(ai, subscription_urls=[sub_url])
    del subscription["outbound_jsons"]
    (work / "ai-subscription-1.json").write_text(json.dumps({"outbounds": [proxy]}))
    (work / "ai-subscription-1.url").write_text(sub_url)
    (work / "ai-subscription-1.user_agent").write_text("sing-box/default")
    check(work, [subscription])
    config = check(work, [subscription, bypass], deferred="ai")
    for group in ("dns", "route"):
        assert matches(config, group, "openai.com")[0]["action"] == "reject"
    assert "ai-out" not in json.dumps(config) and "ai-mixed-in" not in json.dumps(config)
    check(work, [bypass, dict(ai, enabled="0", kill_switch="0")])
    check(work, [bypass, ai], invalid=True)
    check(work, [ai, second], invalid=True)
    for override in [dict(kill_switch="0"), dict(ai_privacy="typo"), dict(action="block"),
                     dict(resolve_real_ip_for_routing="1"), dict(interfaces=["wan"]),
                     dict(excluded_source_ip_cidr=["192.0.2.2"]), dict(source_ip_cidr_text="192.0.2.2"),
                     dict(ports=["443"]), dict(ports_text="443")]:
        check(work, [dict(ai, **override)], invalid=True)
    for override in [dict(dns_client_subnet="192.0.2.0/24"), dict(dont_touch_dhcp="yes"),
                     dict(intercept_client_dns="0")]:
        check(work, [ai], dict(settings, **override), invalid=True)

    check(work, [ai], dnsmasq=dict(server=["/corp.example/192.0.2.5", "/notopenai.com/192.0.2.1"], local="/lan/"))
    for dnsmasq in [dict(port="0"), dict(port="5353"), dict(serversfile="/etc/other"),
                    dict(server=["/other.org/.OpenAI.com./192.0.2.1"]), dict(address="/api.anthropic.com/192.0.2.2"),
                    dict(prokop_server="/com/192.0.2.5"), dict(server="/*.chatgpt.com/192.0.2.1"),
                    dict(server="/#/192.0.2.2")]:
        check(work, [ai], dnsmasq=dnsmasq, invalid=True)

    group = dict(type="selector", tag="group", outbounds=["remote"])
    check(work, [dict(ai, outbound_jsons=list(map(json.dumps, [proxy, group])))])
    for node in [dict(type="direct", tag="secret-marker"), dict(proxy, version="4"),
                 dict(group, providers=["other"]), dict(group, use_all_providers=True),
                 dict(group, outbounds=[]), dict(group, default="direct-out")]:
        check(work, [dict(ai, outbound_jsons=[json.dumps(node)])], invalid=True)
    for node in [dict(proxy, detour="direct-out"), dict(group, outbounds=["remote", "direct-out"]),
                 dict(group, outbounds=["missing"]), dict(group, outbounds=["group"]),
                 dict(group, type="urltest", outbounds=["remote", "bypass-out"])]:
        nodes = [node] if node["tag"] == "remote" else [proxy, node]
        check(work, [dict(ai, outbound_jsons=list(map(json.dumps, nodes)))], bad_graph=True)

print("ai_privacy: PASS", "(including sing-box " + version + ")" if binary else "(set PROKOP_TEST_SING_BOX for loopback)")
PY
