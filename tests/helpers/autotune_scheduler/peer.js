#!/usr/bin/env node
"use strict";

// Replies to the two isolated peers of the real Rust scheduler. The log and
// explicit barrier let tests interrupt a run without network or DPI traffic.
const fs = require("node:fs");
const { execFileSync } = require("node:child_process");
const [mode, file, candidate, flag, ...rest] = process.argv.slice(2);
const env = process.env;
const dir = env.STUB_TUNE_DIR;
const log = line => fs.appendFileSync(dir + "/apply.log", line + "\n");
const sleep = seconds => { if (seconds) execFileSync("sleep", [seconds]); };
function respond(path, fallback) {
  process.stdout.write(fs.existsSync(path) ? fs.readFileSync(path) : JSON.stringify(fallback) + "\n");
}
function plan() {
  try { return JSON.parse(fs.readFileSync(file, "utf8")); }
  catch { return null; }
}
function tune() {
  const host = file;
  const second = (rest[2] || "").split(",").includes("tier=2");
  fs.appendFileSync(dir + (second ? "/calls-tier2.log" : "/calls.log"),
    mode + " " + host + " " + process.argv.slice(4).join(" ").trim() + "\n");
  if (env.PROKOP_AUTOTUNE_PROGRESS) fs.writeFileSync(env.PROKOP_AUTOTUNE_PROGRESS,
    JSON.stringify({ phase: "measuring", done: 3, total: 8 }) + "\n");
  sleep(env.STUB_TUNE_SLEEP);
  const base = dir + "/" + host;
  if (fs.existsSync(base + ".hook")) {
    const hook = fs.readFileSync(base + ".hook", "utf8");
    fs.unlinkSync(base + ".hook");
    execFileSync("sh", ["-c", hook]);
  }
  respond(base + (second ? ".tier2.json" : ".json"),
    { status: "inconclusive", reason: "all_failed", target: { host }, candidates: [] });
}
function apply() {
  const path = dir + "/" + mode + ".json";
  switch (mode) {
    case "status":
      return respond(env.STUB_APPLY_STATUS, { state: null, guards: [], snapshot_operation: false,
        service_action: null, autotune_lock_held: false });
    case "plan": {
      const sel = plan();
      log(["plan", sel?.target.host ?? "-", sel?.selected ?? "-", candidate].join(" "));
      return respond(path, { status: "ready", selected: sel?.selected, target: sel?.target,
        owner: { decided: true, kind: "zapret", section: env.STUB_PLAN_OWNER || "youtube" } });
    }
    case "apply": {
      const sel = plan();
      log(["apply", sel?.owner.section ?? "-", sel?.selected ?? "-", candidate, flag].filter(x => x != null).join(" "));
      const deadline = Date.now() + 60000;
      while (env.STUB_APPLY_WAIT_FILE && !fs.existsSync(env.STUB_APPLY_WAIT_FILE) && Date.now() < deadline)
        sleep("0.1");
      sleep(env.STUB_APPLY_SLEEP);
      return respond(path, { status: "applied", reason: null, applied: true, started_at: 1700000000 });
    }
    case "observe":
      log(mode + " " + file);
      return respond(path, { status: "ok", reason: null, successes: 3, attempted: 3 });
    case "confirm":
      log(mode + " " + file);
      return respond(path, { status: "confirmed", reason: null });
    case "rollback":
      log(process.argv.slice(2).join(" "));
      return respond(path, { status: "rolled_back", phase: "rolled_back", reason: "operator_rollback",
        selected: "fake", mutation: { section: "youtube", option: "nfqws_opt" },
        rollback: { status: "success" }, applied: false });
    default:
      process.exitCode = 1;
  }
}
if (process.argv[1].endsWith("/isolation")) tune();
else apply();
