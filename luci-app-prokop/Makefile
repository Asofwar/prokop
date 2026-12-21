include $(TOPDIR)/rules.mk

PKG_NAME:=luci-app-prokop

include $(realpath $(CURDIR)/../rust)/version.mk
PKG_PO_VERSION:=$(PKG_VERSION)

LUCI_TITLE:=LuCI Prokop app
LUCI_DEPENDS:=+luci-base +prokop
LUCI_PKGARCH:=all
LUCI_LANG.ru:=Русский (Russian)
LUCI_LANG.en:=English
LUCI_MAINTAINER:=Asofwar <7397608+Asofwar@users.noreply.github.com>
LUCI_DESCRIPTION:=Rule-based Prokop LuCI app with hybrid sing-box + zapret orchestration
# LuCI's jsmin breaks section.js (it takes the regex literal after an arrow,
# `=> /^(full|keyword|regex):/`, for a division and mangles the code after
# it) and drops a space inside a nested template literal of
# notifications.js. build.sh ships the views minified with esbuild instead
# (minify_luci_views); a feed build ships them as they are.
LUCI_MINIFY_JS:=0

PKG_LICENSE:=GPL-2.0-or-later
LUCI_LANGUAGES:=en ru

define Build/Prepare/$(PKG_NAME)
	sed -i -e 's/__COMPILED_VERSION_VARIABLE__/$(PROKOP_COMPILED_VERSION)/g' $(PKG_BUILD_DIR)/htdocs/luci-static/resources/view/prokop/main.js
endef

include $(TOPDIR)/feeds/luci/luci.mk

# call BuildPackage - OpenWrt buildroot signature
