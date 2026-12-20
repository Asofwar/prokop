#!/usr/bin/env ucode
require("core.common").rust_dispatch("providers/zapret/runtime", sourcepath(), ARGV);

let runtime = require("providers.nfqueue.runtime");
let provider = require("providers.zapret.common");

runtime.run(provider, ARGV);
