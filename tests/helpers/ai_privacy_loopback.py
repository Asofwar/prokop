"""Check DNS and FakeIP routing with sing-box, using loopback sockets only."""
import ipaddress
import json
import socket
import struct
import subprocess
import sys
import tempfile
import time

HOST = "127.0.0.1"

def bound(kind=socket.SOCK_STREAM):
    s = socket.socket(socket.AF_INET, kind)
    s.settimeout(3)
    s.bind((HOST, 0))
    return s

def free_port(kind=socket.SOCK_STREAM):
    with bound(kind) as s:
        return s.getsockname()[1]

def packet(host, query_type):
    name = b"".join(bytes([len(label)]) + label.encode() for label in host.split("."))
    return struct.pack("!6H", 123, 256, 1, 0, 0, 0) + name + struct.pack("!BHH", 0, query_type, 1)

def lookup(port, name, query_type):
    with bound(socket.SOCK_DGRAM) as s:
        s.sendto(packet(name, query_type), (HOST, port))
        reply = s.recv(4096)
    ident, flags, _, answers, _, _ = struct.unpack_from("!6H", reply)
    assert ident == 123 and flags & 0x8000, reply
    if query_type not in (1, 28):
        assert not answers, reply
        return
    assert answers == 1 and flags & 15 == 0, reply
    return ipaddress.ip_address(reply[-(4 if query_type == 1 else 16):])

def connect(port, target):
    client = socket.create_connection((HOST, port), timeout=3)
    client.sendall(f"CONNECT {target}:443 HTTP/1.1\r\nHost: {target}:443\r\n\r\n".encode())
    return client

def expect_proxy(server, port, target, hostname):
    with connect(port, target) as client, server.accept()[0] as peer:
        peer.settimeout(3)
        version, count = peer.recv(2, socket.MSG_WAITALL)
        assert version == 5 and 0 in peer.recv(count, socket.MSG_WAITALL)
        peer.sendall(b"\x05\x00")
        version, cmd, _, kind, length = peer.recv(5, socket.MSG_WAITALL)
        assert (version, cmd, kind) == (5, 1, 3), (cmd, kind)
        assert peer.recv(length + 2, socket.MSG_WAITALL) == hostname.encode() + struct.pack("!H", 443)
        peer.sendall(b"\x05\x01\x00\x01" + bytes(6))  # proxy fails, no direct fallback
        # Keep the client connected until sing-box terminates the request.
        # A fallback that resolved the hostname would reach our DNS socket.
        try:
            while client.recv(1024):
                pass
        except ConnectionResetError:
            pass

def run(binary, path):
    with open(path, encoding="utf-8") as f:
        config = json.load(f)
    with bound(socket.SOCK_DGRAM) as upstream, bound() as proxy, tempfile.TemporaryDirectory() as tmp:
        proxy.listen()
        dns_port = free_port(socket.SOCK_DGRAM)
        ports = {}
        for name in ("tproxy-in", "tproxy6-in", "ai-mixed-in"):
            port = free_port()
            while port == dns_port or port in ports.values():
                port = free_port()
            ports[name] = port
        # No privileged listeners. Keep the real rule tags and replace only
        # TPROXY with a listener we can send a FakeIP destination through.
        config["inbounds"] = [
            dict(type="direct", tag="dns-in", listen=HOST, listen_port=dns_port),
            *(dict(type="mixed", tag=tag, listen=HOST, listen_port=port) for tag, port in ports.items())
        ]
        config["experimental"] = {}
        config["log"] = {"disabled": True}
        config["route"].pop("default_mark", None)
        config["route"]["auto_detect_interface"] = False
        for server in config["dns"]["servers"]:
            if server["type"] != "fakeip":
                server.update(server=HOST, server_port=upstream.getsockname()[1])
        for node in config["outbounds"]:
            if node["type"] == "socks":
                node.update(server=HOST, server_port=proxy.getsockname()[1])
        with open(tmp + "/config.json", "w", encoding="utf-8") as f:
            json.dump(config, f)
        with subprocess.Popen([binary, "run", "-c", tmp + "/config.json"]) as proc:
            try:
                deadline = time.monotonic() + 4
                while True:
                    try:
                        with socket.create_connection((HOST, ports["tproxy-in"]), timeout=.1):
                            break
                    except OSError:
                        assert proc.poll() is None and time.monotonic() < deadline, "sing-box failed to start"
                        time.sleep(.025)
                for hostname in ("api.anthropic.com", "chatgpt.com", "auth.openai.com"):
                    ip4 = lookup(dns_port, hostname, 1)
                    ip6 = lookup(dns_port, hostname, 28)
                    assert ip4 in ipaddress.ip_network("198.18.0.0/15"), ip4
                    assert ip6 in ipaddress.ip_network("fc00::/18"), ip6
                    for qtype in (16, 64, 65):
                        lookup(dns_port, hostname, qtype)
                    expect_proxy(proxy, ports["tproxy-in"], str(ip4), hostname)
                    expect_proxy(proxy, ports["tproxy6-in"], f"[{ip6}]", hostname)
                    expect_proxy(proxy, ports["ai-mixed-in"], hostname, hostname)
                # An unrelated name (including an embedded service suffix)
                # must be the very first request the regular resolver sees.
                with bound(socket.SOCK_DGRAM) as client:
                    control = packet("api.openai.com.example.net", 1)
                    client.sendto(control, (HOST, dns_port))
                    request = upstream.recv(4096)
                    assert request[12:len(control)] == control[12:], request
            finally:
                proc.terminate()

if __name__ == "__main__":
    run(*sys.argv[1:])
