const net = require("node:net"),
  fs = require("node:fs"),
  udp = require("node:dgram").createSocket("udp4");
const [, , role, dir] = process.argv;
const file = (name) => dir + "/" + name;
const host = "11.2.0.2";
if (role === "server") {
  udp
    .on("message", (data, peer) =>
      udp.send(String(peer.port), peer.port, peer.address),
    )
    .bind(8443);
  net
    .createServer((s) => s.pipe(s))
    .listen(8443, () => fs.writeFileSync(file("server"), ""));
} else {
  const wait = async (name) => {
    while (!fs.existsSync(file(name)))
      await new Promise((r) => setTimeout(r, 15));
  };
  setTimeout(() => process.exit(1), 12000);
  (async () => {
    await wait("server");
    const s = net.connect(8443, host);
    let port;
    for (let i = 1; i <= 3; i++) {
      const data = Buffer.alloc(32768, i);
      await Promise.all([
        new Promise((resolve) => {
          let count = 0;
          function read(chunk) {
            if (!data.subarray(count, count + chunk.length).equals(chunk))
              throw Error("TCP mismatch");
            if ((count += chunk.length) === data.length) {
              s.off("data", read);
              resolve();
            }
          }
          s.on("data", read);
          s.write(data);
        }),
        new Promise((resolve) => {
          udp.once("message", (value) => {
            if (port && port !== String(value)) throw Error("NAT port changed");
            port = String(value);
            resolve();
          });
          udp.send("ping", 8443, host);
        }),
      ]);
      if (i < 3) {
        fs.writeFileSync(file("ready" + i), "");
        await wait("go" + i);
      }
    }
    udp.send("new", 8444, host, () => process.exit(0));
  })();
}
