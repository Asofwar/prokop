#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PROKOP_LIB="$PWD/prokop/files/usr/lib"
python3 - <<'PY'
import json, os, subprocess, tempfile
from pathlib import Path
lib = Path(os.environ['PROKOP_LIB'])
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp)
    fixture, config = work/'fixture.json', work/'config.json'
    def run(module, *args, bad=False):
        p = subprocess.run(['ucode','-L',lib,lib/module,*args],text=True,capture_output=True)
        assert (p.returncode != 0) == bad, p
        if bad:
            assert 'Native' in p.stderr+p.stdout, p
        return p.stdout
    def generate(mode, bad=False, **opts):
        settings = {'.name':'settings','.type':'settings','dns_server':['192.0.2.1'],
                    'bootstrap_dns_server':['192.0.2.1'],'yacd_secret_key':'local-test-secret'}
        rule = {'.name':'ai','.type':'section','action':'connection','domain':'openclaw.ai openai.com',
                'selector_proxy_links':['socks5://192.0.2.1:1080'], **opts}
        if mode:
            rule['dns_mode'] = mode
        rest = {'.name':'other','.type':'section','action':'bypass','domain':'example.org'}
        fixture.write_text(json.dumps(dict(settings=settings,section=[rule,rest])))
        run('config/validator.uc','validate-runtime-fixture',fixture,'{}',bad=bad)
        run('singbox/generator.uc','generate-config-fixture',fixture,config,'127.0.0.1','0','1','','1.14.6',bad=bad)
        if not bad:
            return json.loads(config.read_text())
    def servers(c):
        return [r['server'] for r in c['dns']['rules'] if 'domain_suffix' in r and 'server' in r]
    def signatures():
        return [run('service/state.uc',kind+'-signature-fixture',fixture) for kind in ['dnsmasq','sing-box','nft']]
    old = generate(None)
    baseline = signatures()
    assert generate('fakeip') == old
    scoped = generate('native', kill_switch='1', source_ip_cidr=['192.168.1.2','02:00:00:00:00:01'],
                      excluded_source_ip_cidr=['192.168.1.3','02:00:00:00:00:02'],
                      rule_set_with_subnets=['https://example.com/mixed.srs'])
    assert any('rule_set' in str(r) and r.get('server')=='native-dns-ai' for r in scoped['dns']['rules'])
    assert any('source_mac_address' in str(r) and r.get('server')=='native-dns-ai' for r in scoped['dns']['rules'])
    scoped_fixture=fixture.read_text()
    if os.getenv('NATIVE_SING_BOX'):
        subprocess.run([os.environ['NATIVE_SING_BOX'],'check','-c',config],check=True)
        # Keep the generated DNS and routing rules. Supply the remote list
        # locally so no WAN access is needed in the network namespace.
        scoped.pop('experimental',None)
        for rule in scoped['route']['rule_set']:
            rule.update(type='inline',rules=[{'domain_suffix':['listed.test']}])
            for key in ['url','update_interval','format']:
                rule.pop(key,None)
        (work/'sing.json').write_text(json.dumps(scoped))
    c = generate('native')
    assert servers(c)[-2:] == ['native-dns-ai','fakeip-server'], servers(c)
    assert c['dns']['rules'][0]['inbound']==['native-resolver']
    # Read the initial UDP datagram before switching the direct inbound to
    # DNS handling. Never send the return path through user DNS rules.
    def native_actions(config):
        return [rule['action'] for rule in config['route']['rules']
                if 'native-resolver' in rule.get('inbound', [])]
    assert not native_actions(old)
    assert native_actions(scoped)[:2] == native_actions(c)[:2] == ['sniff', 'hijack-dns']
    assert any(r.get('disable_cache') and r.get('server')=='native-dns-ai' for r in c['dns']['rules'])
    ins = [i for i in c['inbounds'] if i['tag'].startswith('native-') and i['type']=='tproxy']
    assert len(ins)==2 and {i['listen'] for i in ins} == {'127.0.0.1','::1'}
    assert any(r.get('inbound')==[i['tag'] for i in ins] and r.get('outbound')=='ai-out' for r in c['route']['rules'])
    assert all(a != b for a,b in zip(baseline, signatures()))
    assert signatures()[-1].strip() == run('nft/apply.uc','nft-runtime-signature-fixture',fixture).strip()
    port = ins[0]['listen_port']
    batch = work/'nft'
    os.environ['PROKOP_NFT_BATCH_FILE'] = str(batch)
    run('nft/apply.uc','nft-add-section-priority-rules-fixture',fixture,'ProkopTable','lan','local4','local6','0x04000000','198.18.0.0/15','fc00::/18')
    rules = batch.read_text()
    for family, address in [(4,'127.0.0.1'),(6,'[::1]')]:
        assert f'prokop_native_{port}_{family}' in rules and f'to {address}:{port}' in rules, rules
    if os.getenv('NATIVE_NETNS'):
        prefix = """add table inet ProkopTable
add set inet ProkopTable lan { type ifname; }
add chain inet ProkopTable proxy { type filter hook prerouting priority -99; }
add chain inet ProkopTable priority_rules
"""
        subprocess.run(['unshare','-Urn','nft','-f','-'], input=prefix+rules, text=True, check=True)
    state = work/'uci'
    os.environ.update(PROKOP_UCI_STATE_FILE=str(state),DNSMASQ_INIT='/bin/true',
                      PROKOP_DNSMASQ_CONFIG_FILE=str(work/'dhcp'),KILLSWITCH_STATE_DIR=str(work),
                      PROKOP_RUNTIME_STATE_DIR=str(work), PATH=str(work)+':'+os.environ['PATH'])
    state.write_text('')
    fixture.write_text(scoped_fixture)
    batch.write_text('')
    run('nft/apply.uc','nft-add-section-priority-rules-fixture',fixture,'ProkopTable','lan','local4','local6','0x04000000','198.18.0.0/15','fc00::/18')
    run('nft/apply.uc','nft-populate-runtime-sets-fixture',fixture,'1','','ProkopTable','set4','ports','pairs','lan','local4','0x04000000','set6','pairs6','local6')
    protected=batch.read_text()
    assert 'ProkopNativeGuard guard' in protected and 'counter reject' in protected, protected
    for chain in ['ProkopTable priority_rules','ProkopNativeGuard guard']:
        matches=[r for r in protected.splitlines() if chain in r and 'prokop_native_' in r]
        assert len(matches)==4 and all('excluded_sources_mac' in r and 'excluded_sources' in r for r in matches), matches
        assert any('ether saddr @prokop_rule_ai_sources_mac' in r for r in matches)
    helpers=json.loads(subprocess.check_output(['ucode','-L',lib,'-e',
        'print(sprintf("%J",require("dns.native").instances(require("core.common").read_json_file(ARGV[0]).section)))',fixture]))
    assert len(helpers)==1
    # Verify the registration and cleanup contract without the host's procd.
    (work/'dnsmasq').write_text('#!/bin/sh\necho "options: no-ipset nftset dnssec"\n')
    (work/'ubus').write_text("""#!/bin/sh
case "$3" in
  set) echo "$4" >"$PROKOP_RUNTIME_STATE_DIR/service.json" ;;
  list) echo '{"prokop-native-dns":{"instances":{"dns_23112":{"running":true}}}}' ;;
  *) exit 1 ;;
esac
""".replace('23112',str(port)))
    for tool in ['ubus','dnsmasq']:
        (work/tool).chmod(0o755)
    def service(code):
        subprocess.run(['ucode','-L',lib,'-e','let dns=require("dns.native");'+code,fixture],check=True)
        return json.loads((work/'service.json').read_text())['instances']
    assert service('if (dns.prepare(require("core.common").read_json_file(ARGV[0]).section)==null) exit(1);')==helpers
    assert service('if (!dns.apply({})) exit(1);')=={}
    cmd=helpers['dns_'+str(port)]['command']
    assert 'ProkopNativeGuard' in cmd[-1] and 'ProkopTable' in cmd[-1]
    if os.getenv('NATIVE_NETNS'):
        (work/'protected').write_text(protected)
        (work/'protected.json').write_text(scoped_fixture)
        (work/'args').write_text('\n'.join(cmd[2:])+'\n')
    vpn = generate('native', interface='wgtest', selector_proxy_links=[])
    assert not any(i['tag'].startswith('native-') and i['type']=='tproxy' for i in vpn['inbounds'])
    batch.write_text('')
    run('nft/apply.uc','nft-add-section-priority-rules-fixture',fixture,'ProkopTable','lan','local4','local6','0x04000000','198.18.0.0/15','fc00::/18')
    assert 'mark set 0x1000' in batch.read_text() and 'tproxy' not in batch.read_text()
    if os.getenv('NATIVE_NETNS'):
        subprocess.run(['unshare','-Urn','bash','tests/helpers/native_netns.sh',str(batch),str(port)],check=True)
    kernel_signatures = signatures()
    locked = generate('native',interface='wgtest',selector_proxy_links=[],kill_switch='1')
    assert any(i['tag']=='native-ai-4' for i in locked['inbounds'])
    assert all(a!=b for a,b in zip(kernel_signatures,signatures()))
    run('killswitch/runtime.uc','render-dns-fixture',config,'ai',work/'blocked')
    assert 'openclaw.ai' in (work/'blocked').read_text()
    cache=work/'config.json.rulesets'
    cache.mkdir(exist_ok=True)
    (cache/'ai-remote-domains-ruleset.json').write_text(json.dumps({'version':3,'rules':[{'domain_suffix':['plain.test']}]}))
    lists=generate('native',domain='',rule_set=['https://example.com/domains.srs'],
                   remote_domain_lists=['https://example.com/domains.txt'],kill_switch='1')
    assert any(r.get('server')=='native-dns-ai' and 'rule_set' in r for r in lists['dns']['rules'])
    device=generate('native',domain='',remote_domain_lists=['https://example.com/domains.txt'],
                    source_ip_cidr=['192.168.1.2'],kill_switch='1')
    assert any(i['tag']=='source-dns-in' for i in device['inbounds'])
    assert generate(None)==old
    generate('unknown', True)
    for opts in [dict(ports=['443']),dict(ai_privacy='codex')]:
        generate('native', True, **opts)
print('native_dns: PASS')
PY
