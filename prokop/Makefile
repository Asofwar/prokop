include $(TOPDIR)/rules.mk

PKG_NAME:=prokop

include $(realpath $(CURDIR)/../rust)/version.mk

PKG_MAINTAINER:=Asofwar <7397608+Asofwar@users.noreply.github.com>
PKG_LICENSE:=GPL-2.0-or-later

include $(INCLUDE_DIR)/package.mk

define Package/prokop-core
	SECTION:=net
	CATEGORY:=Network
	TITLE:=Prokop native Rust core
	URL:=https://github.com/Asofwar/prokop
	DEPENDS:=@(x86_64||aarch64)
endef

define Package/prokop
	SECTION:=net
	CATEGORY:=Network
	DEPENDS:=+ca-bundle +kmod-inet-diag +kmod-tun +curl +prokop-core +conntrack +kmod-nft-tproxy +bind-dig +nftables-json +kmod-nft-nat +ip-full
	EXTRA_DEPENDS:=prokop-core (=$(PKG_VERSION))
	CONFLICTS:=https-dns-proxy nextdns luci-app-passwall luci-app-passwall2
	TITLE:=Prokop backend service
	URL:=https://github.com/Asofwar/prokop
	PKGARCH:=all
endef

define Package/prokop/description
	Rule-based Prokop backend with hybrid sing-box + zapret orchestration
endef

define Build/Configure
endef

PROKOP_TRIPLE:=$(if $(filter aarch64_cortex-a53,$(ARCH_PACKAGES)),aarch64,$(if $(filter x86_64,$(ARCH_PACKAGES)),x86_64))-unknown-linux-musl
PROKOP_CORE_BINARY?=$(PROKOP_RUST_DIR)/target/$(PROKOP_TRIPLE)/release/prokop-core
PKG_FILE_DEPENDS+=$(PROKOP_RUST_DIR)/src $(PROKOP_RUST_DIR)/Cargo.toml $(PROKOP_RUST_DIR)/Cargo.lock $(PROKOP_RUST_DIR)/libuci

define Build/Compile
	$(if $(filter x86_64 aarch64_cortex-a53,$(ARCH_PACKAGES)),,$(error Unsupported Prokop architecture: $(ARCH_PACKAGES)))
	$(if $(filter file,$(origin PROKOP_CORE_BINARY)),cd "$(PROKOP_RUST_DIR)" && CC=cc bash prepare-uci.sh && \
		CARGO_TARGET_DIR="$(PROKOP_RUST_DIR)/target" CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
		CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld cargo build --locked --release --target "$(PROKOP_TRIPLE)")
	test -x "$(PROKOP_CORE_BINARY)"
endef

define Package/prokop-core/install
	$(INSTALL_DIR) $(1)/usr/libexec
	$(INSTALL_BIN) $(PROKOP_CORE_BINARY) $(1)/usr/libexec/prokop-core
endef

# default_prerm sources this script with the action as the second argument.
define Package/prokop/prerm
#!/bin/sh
[ -n "$${IPKG_INSTROOT}" ] && exit 0
prokop_action="$$2"
prokop_version="$$3"
if [ -z "$$prokop_action" ] &&
	{ [ -n "$${APK_SCRIPT}" ] || [ -z "$${PKG_ROOT}" ] || [ "$${PKG_UPGRADE}" != 1 ]; }; then
	prokop_action=remove
fi
case "$$prokop_version" in
	*[!A-Za-z0-9.~+_-]*) prokop_version= ;;
esac
/usr/bin/prokop package_prerm $${prokop_action:+"$$prokop_action"} $${prokop_version:+"$$prokop_version"} >/dev/null 2>&1
exit 0
endef
# Match the release packages' hooks, including migration failures.
define Package/prokop/postinst
#!/bin/sh
[ -n "$${IPKG_INSTROOT:-}" ] && exit 0
core=/usr/libexec/prokop-core
lib=/usr/lib/prokop
"$$core" router-v1 service/package "$$lib" restore-config &&
    "$$core" router-v1 config/migration "$$lib" migrate
migration=$$?
PROKOP_PACKAGE_POSTINST=1 "$$core" router-v1 service/feeds "$$lib" reconcile ||
    logger -t prokop "[warn] Package mirror migration failed (status $$?)"
# Always restore service state, even when the migration reported an error.
/usr/bin/prokop package_postinst
postinst=$$?
[ "$$migration" -eq 0 ] || exit "$$migration"
exit "$$postinst"
endef

# apk runs a pre-upgrade script only for a package with Package/preinst
# (include/package-pack.mk): "export PKG_UPGRADE=1" and this text, run as
# "pre-upgrade <new version> <old version>" with the installed
# /usr/bin/prokop. It stops Prokop for the upgrade as build.sh's
# backend-pre-upgrade.sh, and its failure keeps the installed release. The
# same text is the apk's pre-install and the ipk's preinst, run before an
# install or after prerm stopped Prokop for an opkg upgrade: those do nothing.
define Package/prokop/preinst
#!/bin/sh
[ -n "$${IPKG_INSTROOT}" ] && exit 0
[ "$${APK_SCRIPT}" = pre-upgrade ] || exit 0
prokop_version="$$1"
case "$$prokop_version" in
	*[!A-Za-z0-9.~+_-]*) prokop_version= ;;
esac
/usr/bin/prokop package_prerm upgrade $${prokop_version:+"$$prokop_version"} >/dev/null 2>&1
endef

define Package/prokop/conffiles
/etc/config/prokop
endef

define Package/prokop/install
	$(INSTALL_DIR) $(1)/etc/init.d
	$(INSTALL_BIN) ./files/etc/init.d/prokop $(1)/etc/init.d/prokop
	$(INSTALL_BIN) ./files/etc/init.d/prokop-torrserver-direct $(1)/etc/init.d/prokop-torrserver-direct
	$(INSTALL_BIN) ./files/etc/init.d/prokop-torrserver $(1)/etc/init.d/prokop-torrserver
	$(INSTALL_BIN) ./files/etc/init.d/prokop-killswitch $(1)/etc/init.d/prokop-killswitch
	$(INSTALL_BIN) ./files/etc/init.d/prokop-dns-failsafe $(1)/etc/init.d/prokop-dns-failsafe
	$(INSTALL_BIN) ./files/etc/init.d/prokop-fw-watch $(1)/etc/init.d/prokop-fw-watch
	$(INSTALL_DIR) $(1)/lib/upgrade/keep.d
	$(INSTALL_DATA) ./files/lib/upgrade/keep.d/prokop-killswitch $(1)/lib/upgrade/keep.d/prokop-killswitch
	$(INSTALL_DATA) ./files/lib/upgrade/keep.d/prokop-torrserver $(1)/lib/upgrade/keep.d/prokop-torrserver
	$(INSTALL_DIR) $(1)/etc/hotplug.d/ntp
	$(INSTALL_DATA) ./files/etc/hotplug.d/ntp/60-prokop-time $(1)/etc/hotplug.d/ntp/60-prokop-time
	$(INSTALL_DIR) $(1)/usr/share/nftables.d/ruleset-post
	$(INSTALL_DATA) ./files/usr/share/nftables.d/ruleset-post/90-prokop-killswitch-loader.nft $(1)/usr/share/nftables.d/ruleset-post/90-prokop-killswitch-loader.nft

	$(INSTALL_DIR) $(1)/etc/config
	$(INSTALL_CONF) ./files/etc/config/prokop $(1)/etc/config/prokop

	$(INSTALL_DIR) $(1)/usr/bin
	$(INSTALL_BIN) ./files/usr/bin/prokop $(1)/usr/bin/prokop

	$(INSTALL_DIR) $(1)/usr/libexec
	$(INSTALL_BIN) ./files/usr/libexec/prokop-ro $(1)/usr/libexec/prokop-ro

	$(INSTALL_DIR) $(1)/usr/share/prokop/defaults
	$(INSTALL_DATA) ./files/etc/config/prokop $(1)/usr/share/prokop/defaults/prokop

	find $(1) -mindepth 1 -type d -exec chmod 0755 {} +
endef

$(eval $(call BuildPackage,prokop-core))
$(eval $(call BuildPackage,prokop))
