//! Component selection, package and binary update transactions.
pub(super) mod action;
mod arch;
pub(in crate::router) mod bundle;
mod progress;
mod release;
use super::*;

fn words(data: &str) -> Vec<String> {
    data.split_ascii_whitespace().map(str::to_owned).collect()
}
fn emit(value: Option<impl std::fmt::Display>) {
    if let Some(v) = value {
        println!("{v}");
    }
}
fn input() -> Result<String> {
    Ok(io::read_to_string(io::stdin())?)
}
fn document() -> Result<Value> {
    Ok(serde_json::from_str(&input()?).unwrap_or_default())
}

pub(super) fn updater(_: &Router, args: &[&str]) -> Result<u8> {
    let (mode, a, b, c, d) = (
        arg(args, 0),
        arg(args, 1),
        arg(args, 2),
        arg(args, 3),
        arg(args, 4),
    );
    match mode {
        "object-get-default" => println!("{}", document()?.opt(a, b)),
        "string-remove-suffix" => println!("{}", a.strip_suffix(b).unwrap_or(a)),
        "github-response-ok" => require(release::ok(&document()?))?,
        "prokop-release-plan" => {
            let platform = bundle::Platform::detect(b).map_err(invalid)?;
            let asset = platform.select(&document()?, a).ok_or_else(failed)?;
            println!(
                "{}\t{}\t{}\t{}",
                asset.page, asset.name, asset.url, asset.hash
            );
        }
        "release-metadata-tsv" => {
            let doc = document()?;
            let (tag, url) = (doc.s("tag_name"), doc.s("html_url"));
            if !tag.is_empty() && release::field(&tag) && release::field(&url) {
                println!("{tag}\t{url}");
            }
        }
        "openwrt-release-value" => emit(arch::release(&read(a), b)),
        "openwrt-release-series" => {
            emit(arch::release(&read(a), "DISTRIB_RELEASE").and_then(arch::series))
        }
        "stdin-first-line-last-field" => emit(
            input()?
                .lines()
                .next()
                .and_then(|l| l.split_ascii_whitespace().next_back()),
        ),
        "updates-arch-package-version" => println!("{}", arch::package_version(a, b)),
        "updates-zapret-bundle-version" | "updates-zapret2-bundle-version" => {
            println!("{}", arch::bundle_version(a, mode.contains("zapret2")))
        }
        "updates-normalize-sing-box-version" | "updates-normalize-zapret-version" => {
            println!("{}", arch::normalize(a, mode.contains("zapret")))
        }
        "prokop-release-version-valid" => require(bundle::Version::parse(a).is_some())?,
        "prokop-release-version-compare" => {
            let l = bundle::Version::parse(a).ok_or_else(failed)?;
            let r = bundle::Version::parse(b).ok_or_else(failed)?;
            println!("{}", l.cmp(&r) as i8);
        }
        "updates-zip-inner-package-path" => emit(arch::zip(&input()?, a, b, c)),
        "updates-archive-member-path" => emit(
            input()?
                .lines()
                .map(str::trim)
                .find(|s| arch::member_safe(s) && process::base(s) == a),
        ),
        "updates-opkg-arch-list" => {
            for word in arch::opkg_arches(&input()?) {
                println!("{word}");
            }
        }
        "updates-arch-candidates" => {
            let list = arch::candidates(a);
            let target = list.first().ok_or_else(failed)?;
            println!("{target}\t{}", list.join(" "));
        }
        "string-has-whitespace-field" => require(a.split_ascii_whitespace().next().is_some())?,
        "file-whitespace-list" => println!("{}", words(&fs::read_to_string(a)?).join(" ")),
        "sing-box-extended-arch-suffix" => println!("{}", arch::suffix(a, b).ok_or_else(failed)?),
        "sing-box-extended-asset-url" | "sing-box-extended-package-asset-url" => {
            let compressed = mode == "sing-box-extended-asset-url";
            require(!compressed || c == "1")?;
            println!(
                "{}",
                release::extended(&document()?, a, b, compressed)
                    .ok_or_else(failed)?
                    .url
            );
        }
        "updates-opkg-package-version" => emit(input()?.lines().find_map(|s| {
            let mut fields = s.split_ascii_whitespace();
            if fields.next()? == a && fields.next()? == "-" {
                fields.next()
            } else {
                None
            }
        })),
        "named-release-select-asset" => {
            emit(release::named(&document()?, a, b, c, &words(d)).map(|v| v.tsv(true)))
        }
        "release-select-arch-suffix-asset" => {
            emit(release::select(&document()?, &words(b), a, None).map(|v| v.tsv(true)))
        }
        "byedpi-select-asset" => {
            emit(release::byedpi(&document()?, a, b, &words(c)).map(|v| v.tsv(false)))
        }
        "updates-check-result-row" => {
            let (title, desc) = release::check_row(a, b, c, d).ok_or_else(failed)?;
            println!("{title}\t{desc}");
        }
        _ => return Ok(1),
    }
    Ok(0)
}

fn check_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|v| v.is_ascii_hexdigit())
}
