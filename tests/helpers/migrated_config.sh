#!/usr/bin/env bash
# Source the current migration markers directly from the native migrator.
migrated_settings_state() {
  local lib="$1" scratch="$2" state
  echo '{"settings":{".name":"settings",".type":"settings",".anonymous":false,"config_version":"0"}}' >"$scratch/settings.json"
  state=$("$PROKOP_RUST_CORE" router-v1 config/migration "$lib" migrate-fixture "$scratch/settings.json" prokop) || return 1
  jq -er '.config.settings | select(.config_version != "0" and (.applied_migrations | length) > 0) |
    "prokop.settings.config_version=\(.config_version)\nprokop.settings.applied_migrations=\(.applied_migrations | join(" "))"' <<<"$state"
}
