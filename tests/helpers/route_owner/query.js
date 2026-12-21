"use strict";

const { nativeBatch } = require("../property/scaffold");
const outbounds = [
  { type: "direct", tag: "direct-out" }, { type: "direct", tag: "bypass-out" },
  { type: "vless", tag: "main-out" }, { type: "direct", tag: "youtube-out", routing_mark: 0x01000001 },
  { type: "direct", tag: "discord-out", routing_mark: 0x01000002 },
];

function resolve(config, sections, target) {
  const [result] = nativeBatch("/usr/lib/prokop", "route", [{ config, sections, target }]);
  return result;
}
function generate(lib, file, inputs) {
  const sections = require("node:fs").readFileSync(file, "utf8");
  return nativeBatch(lib, "route", inputs.map(input => {
    if (input.rule) return { rule: input.rule, target: { host: input.host, ip: "198.18.0.7", fakeip: true } };
    const target = input.t || { host: input.host, ip: input.ip, fakeip: input.fakeip };
    return { sections, target, config: { route: { final: "direct-out", rules: input.rules }, outbounds } };
  }));
}
module.exports = { generate, resolve };
