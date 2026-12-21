"use strict";
const fs = require("node:fs");
const {resolve} = require("./query");
const [uci,file,host,tags,extra] = process.argv.slice(2);
const sections = fs.readFileSync(uci, "utf8");
const data = JSON.parse(fs.readFileSync(file, "utf8"));
const route = {final:"direct-out", rules:data.rules, rule_set:data.rule_set};
if (tags) {
  route.rule_set = data.route.rule_set.concat(JSON.parse(extra));
  route.rules = tags.split(",").map(tag => ({action:"route", inbound:["tproxy-in"], rule_set:[tag],
    outbound:tag === "plain" ? "youtube-out" : "main-out"}));
}
const outbounds = [{type:"direct",tag:"direct-out"}, {type:"vless",tag:"main-out"},
  {type:"direct",tag:"youtube-out",routing_mark:16777217}];
const target = {host:host || data.host, ip:data.ip || "198.18.0.9", fakeip:data.fakeip !== false};
const {status, reason, route_rule:rule, section, kind} = resolve({route,outbounds},sections,target);
if (tags) console.log([status, rule, section].map(String).join(" "));
else console.log(JSON.stringify({status, reason, rule, section, kind}));
