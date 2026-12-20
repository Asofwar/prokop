#!/usr/bin/env ucode
require("core.common").rust_dispatch("providers/zapret2/runtime", sourcepath(), ARGV);

let runtime = require("providers.nfqueue.runtime");
let provider = require("providers.zapret2.common");

runtime.run(provider, ARGV);
