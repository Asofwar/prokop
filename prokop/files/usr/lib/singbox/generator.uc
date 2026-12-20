#!/usr/bin/env ucode

let common = require("core.common");
common.rust_dispatch("singbox/generator", sourcepath(), ARGV);

// Avoid compiling the ucode fallback while the Rust worker runs.
require("singbox.generator_ucode").run(ARGV);
