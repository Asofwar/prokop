# Included from both feed recipes. The package manager's complete version
# already contains its release suffix, so the SDK must not append a second one.
PROKOP_RUST_DIR:=$(realpath $(CURDIR)/../rust)
PROKOP_VERSIONS:=$(shell bash "$(PROKOP_RUST_DIR)/versions.sh" $(if $(CONFIG_USE_APK),apk,ipk))
PROKOP_COMPILED_VERSION:=$(word 1,$(PROKOP_VERSIONS))
PKG_VERSION:=$(word 2,$(PROKOP_VERSIONS))
PKG_RELEASE:=
ifeq ($(PKG_VERSION),)
$(error Missing or invalid Prokop version, keep rust/ alongside the feed packages)
endif
