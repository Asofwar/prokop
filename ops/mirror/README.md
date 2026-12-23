# Optional dependency mirror

Prokop 3.x uses GitHub Releases for `Asofwar/prokop` by default. An explicit
HTTPS release channel can supply its own version 3 catalog. With the default
settings, a router uses the official OpenWrt feeds and the original list,
rule-set, sing-box-extended and Zapret-Manager sources. The scripts here let the fork owner (or anyone) run a self-hosted
accelerator for those dependencies, for networks where the original hosts are
slow or unreachable.

To opt in during installation, pass `--mirror https://mirror.example.org` to
the verified Prokop installer. To update an existing installation, run the
following commands on the router.

```sh
uci set prokop.settings.mirror_base_url=https://mirror.example.org
uci commit prokop
/usr/libexec/prokop-core router-v1 service/feeds /usr/lib/prokop reconcile
```

`router-bootstrap.sh MIRROR_URL` obtains the stable installer over HTTPS and
passes the chosen dependency mirror. For previews, use the binary from the
matching bundle. An empty `mirror_base_url` disables the mirror.
The legacy upstream mirrors
(`mirror.infotechtg.ru`, `mirror.51343.ru`) are recognised only to clean them
out of existing configurations and package feeds.

The installer never adds the mirror's signing key or package feed to the
router. The Rust backend removes obsolete repository entries and keys during
migration. Setting a dependency mirror leaves the Prokop release source alone.

## URL layout keeps the upstream `forkop` names

Prokop is the renamed Forkop, but a mirror keeps the URL layout of the
upstream Forkop mirrors, because routers and those mirrors share it as a
protocol: lists under `<mirror>/forkop/lists/...` (including `b4geoip-forkop`),
sing-box-extended metadata under `<mirror>/forkop/sing-box-extended/...`, the
release copies under `<mirror>/forkop/...` and the platform index
`<mirror>/openwrt/forkop-platforms.tsv`. That is why the default `MIRROR_ROOT`
of the sync scripts still ends in `/public/forkop`. Do not rename these public
paths: Prokop routers request exactly them.

## Upgrading a mirror host set up before the rename

The public URLs stay the same, but the host-side names of the scripts and
services changed from `forkop` to `prokop`. When you deploy the renamed
scripts on an existing host, move the host configuration with them:

| Before | After |
|---|---|
| `forkop-*.service`, `forkop-*.timer` | `prokop-*.service`, `prokop-*.timer` (disable the old units first) |
| `sync-forkop.sh`, `sync-forkop-release.py`, `publish-forkop-feed.sh`, `update-forkop-from-git.sh`, `/usr/local/sbin/sync-forkop-mirror` | `sync-prokop.sh`, `sync-prokop-release.py`, `publish-prokop-feed.sh`, `update-prokop-from-git.sh`, `/usr/local/sbin/sync-prokop-mirror` |
| `/etc/default/forkop-openwrt-mirror` | `/etc/default/prokop-openwrt-mirror` |
| `/etc/forkop-mirror/platforms.conf` | `/etc/prokop-mirror/platforms.conf` |
| `/mnt/storage/forkop-mirror`, user and group `forkop-mirror` | `/mnt/storage/prokop-mirror`, user and group `prokop-mirror` |
| compose project and container `forkop-zapret-cache` | `prokop-zapret-cache` (also in the Caddyfile `reverse_proxy`) |
| `FORKOP_*` environment variables (`FORKOP_GITHUB_REPOSITORY`, `FORKOP_APK_PRIVATE_KEY`, ...) | `PROKOP_*` with the same suffix |

Move the platform list before the first run of the renamed `sync-openwrt.sh`:
without `/etc/prokop-mirror/platforms.conf` (or `OPENWRT_PLATFORMS_FILE`) it
falls back to the single-platform default and publishes an index that lists
only that platform, so routers on the other platforms would leave their feeds
alone. The default release repository is now `Asofwar/prokop`; GitHub
redirects API requests for `Asofwar/forkop`, but set the new name explicitly.

## OpenWrt feeds

`sync-openwrt.sh` mirrors the OpenWrt target, kernel, and package feeds needed by
Prokop. Supported platforms are configured with one target/architecture pair per
line. Blank lines, full-line comments, and trailing comments are accepted:

```text
mediatek/filogic aarch64_cortex-a53
rockchip/armv8 aarch64_generic
# Optional examples:
x86/64 x86_64
ramips/mt7621 mipsel_24kc
```

The `rockchip/armv8 aarch64_generic` mapping is published by OpenWrt in the
[`24.10.6`](https://downloads.openwrt.org/releases/24.10.6/targets/rockchip/armv8/profiles.json)
and [`25.12.3`](https://downloads.openwrt.org/releases/25.12.3/targets/rockchip/armv8/profiles.json)
target profiles.

Copy `openwrt-platforms.conf.example` to
`/etc/prokop-mirror/platforms.conf`, copy `openwrt-mirror.env.example` to
`/etc/default/prokop-openwrt-mirror`, and run the systemd service. The
environment file is optional. Without a configured file, the script retains the
legacy single-platform default (`mediatek/filogic aarch64_cortex-a53`). Existing
`OPENWRT_TARGET` and `OPENWRT_ARCH` variables also retain their single-platform
behavior.

After every completely successful run, the script atomically publishes
`/openwrt/forkop-platforms.tsv`. Each row contains:

```text
target<TAB>architecture<TAB>release<TAB>format
```

When a mirror is enabled, the installer and the package scripts read this index
before they change any package feed, and leave the feeds untouched when the
index is unreachable or does not list the router's release and architecture.
The exact release and kernel ABI in an existing feed URL are preserved, and
third-party firmware feeds are not replaced. When the mirror is disabled again,
feeds that point at a legacy upstream mirror are restored to
`https://downloads.openwrt.org`; feeds on any other host are left alone.

The synchronization configuration in this directory includes OpenWrt
**24.10.0, 24.10.1, 24.10.5 and 25.12.5** for Filogic and Rockchip. These are
planned combinations, not a promise that all files have already finished
downloading; consult the live platform index before pointing routers at it.

Adding a line can require substantial storage: every target has its own package
and kernel ABI trees, while package feeds are downloaded once per unique
architecture. A merged code change does not enable a platform on a mirror; the
mirror operator must update the production configuration and finish a full
successful synchronization first.

## Prokop release copies

`sync-prokop-release.py` checks asset sizes and SHA-256 digests of the latest
stable 3.x release from `PROKOP_GITHUB_REPOSITORY` (default `Asofwar/prokop`).
`publish-prokop-feed.sh` validates the release files and creates the static
catalog and a signed APK index per architecture. Each directory under
`<mirror>/forkop/mirror/current/<arch>/` contains just one matching core plus
the common packages. The supported profiles are listed in [rust/targets.txt](../../rust/targets.txt).
Use `sync-prokop.sh` for a static copy without generating signed feeds.
`update-prokop-from-git.sh` builds each distinct musl target from a stable source
tag using [cross.sh](../../rust/cross.sh). A local rebuild can have different package checksums.

Keep [build-release-catalog.py](../hosting/build-release-catalog.py) in its
repository location or install it as `/usr/local/lib/prokop/build-release-catalog.py`
together with `/usr/local/lib/prokop/targets.txt` from the same revision.
Both the sync program and publisher accept its absolute path via
`PROKOP_CATALOG_TOOL`. Use Python 3.11 or later. The signed variant also
needs the OpenWrt host `apk` binary, OpenSSL and a persistent private key
outside the public directory. Set `APK_BIN`, `PROKOP_APK_PRIVATE_KEY`,
`PROKOP_PUBLISH_COMMAND` and `MIRROR_ROOT` on the mirror host before
starting `prokop-release-sync.service`. A static release copy is independent
of a router's opt-in to dependency mirroring.

## Zapret-Manager cache (home mirror)

`home/zapret-compose.yml` runs a separate, non-root Python service with no published
host ports, 128 MiB RAM, 0.25 CPU and 32 PIDs. Its cache is limited to 2 GiB/512
entries, downloads to 128 MiB, and request workers to eight. Only the repositories
listed in `zapret-manager-cache.py` and the two Routerich feed directories are
accepted. Redirect destinations and resolved public IP addresses are checked;
TLS still verifies the original hostname. No credentials or request URLs are logged.
The cache container uses its own public DNS resolvers (1.1.1.1/8.8.8.8), since
the home LAN resolver can return Fake-IP addresses. Host and other containers'
DNS settings are not changed.

The entry script served from Screamshow/Zapret-Manager is adapted to default to
the mirror's own public URL, including after it recreates its own launchers.
Set it in `ZAPRET_MANAGER_MIRROR` (for example in an `.env` file next to the
compose file); the service refuses to start without it. Routers without a
configured mirror run Zapret-Manager directly from GitHub and never see this
cache. This is a download cache, not validation or endorsement of every
optional action in the third-party manager. Some optional tools still use their
original external URLs; do not claim the manager is completely offline or
install it unattended.

On a home deployment, use the pinned, locally available Python image
in `home/zapret-compose.yml`. Install the script/config under
`/mnt/storage/prokop-mirror/config/` and create only
`/mnt/storage/prokop-mirror/data/cache/zapret-manager` owned by 65534:65534.
Start the separate compose project, warm the manager endpoint, and validate
`home/web-with-zapret.Caddyfile` before applying it to the mirror's own web service.
Back up its old Caddyfile first. Never restart a shared edge Caddy or other
projects. Rollback: restore that Caddyfile, restart only
`prokop-mirror-web.service`, then stop only the cache compose project.

## Releases

The [stable channel](../hosting/README.md) only includes stable 3.x tags.
Preview builds on `prokop-3.0-rust` and development tags produce downloadable
artifacts through the read-only Rust workflow. Before tagging a stable release,
check upgrade, HTTPS subscriptions, URLTest, Priority, latency, reload and
reboot recovery on a real OpenWrt router.
