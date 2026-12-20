#!/usr/bin/env ucode

let check = require("providers.nfqueue.check");

let rust_lib = require("fs").dirname(require("fs").dirname(require("fs").dirname(require("fs").realpath(sourcepath()))));
if (require("fs").stat(rust_lib + "/core/common.uc")) {
    push(REQUIRE_SEARCH_PATH, rust_lib + "/*.uc");
    require("core.common").rust_dispatch("providers/zapret2/check", sourcepath(), ARGV);
}
check.run(ARGV, "providers/zapret2/check.uc");
