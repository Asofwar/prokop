#!/usr/bin/env ucode

let validator = require("providers.nfqueue.validator");

const KIND = "nfqws";
const USAGE = "providers/zapret/validator.uc <validate|validate-json|strategy-or-default> <nfqws> <strategy> [legacy-default]";

function validate_strategy(kind, raw_opt, legacy_default) {
    return validator.validate_expected_strategy(KIND, kind, raw_opt, legacy_default);
}

function module_exports() {
    return {
        normalize_strategy_whitespace: validator.normalize_strategy_whitespace,
        strategy_or_default: validator.strategy_or_default,
        validate_strategy
    };
}

if (sourcepath(1) != null && sourcepath(1) != "")
    return module_exports();

let rust_lib = require("fs").dirname(require("fs").dirname(require("fs").dirname(require("fs").realpath(sourcepath()))));
if (require("fs").stat(rust_lib + "/core/common.uc")) {
    push(REQUIRE_SEARCH_PATH, rust_lib + "/*.uc");
    require("core.common").rust_dispatch("providers/zapret/validator", sourcepath(), ARGV);
}
validator.run_expected(KIND, USAGE, ARGV);
