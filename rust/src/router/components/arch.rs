use super::*;

pub(super) fn candidates(list: &str) -> Vec<String> {
    let mut result = vec![];
    for arch in list
        .split_ascii_whitespace()
        .filter(|v| !matches!(*v, "all" | "noarch"))
    {
        let bases: &[&str] = match arch {
            s if s.starts_with("aarch64_") => &["aarch64_generic"],
            s if s.starts_with("riscv64_") => &["riscv64_generic"],
            "arm_cortex-a7_neon-vfpv4" => &["arm_cortex-a7_vfpv4", "arm_cortex-a7"],
            s if s.starts_with("arm_cortex-a7_") => &["arm_cortex-a7"],
            s if s.starts_with("arm_cortex-a9_") => &["arm_cortex-a9"],
            "mipsel_24kc_24kf" => &["mipsel_24kc"],
            _ => &[],
        };
        for name in std::iter::once(arch).chain(bases.iter().copied()) {
            let mut add = |s: &str| {
                if !matches!(s, "" | "all" | "noarch") && !result.iter().any(|v| v == s) {
                    result.push(s.to_owned());
                }
            };
            add(name);
            if let Some((bare, _)) = name.split_once('+') {
                add(bare);
            }
            if let Some((bare, "musl" | "uclibc" | "glibc")) = name.rsplit_once(['_', '-', '.']) {
                add(bare);
            }
        }
    }
    result
}

pub(super) fn opkg_arches(input: &str) -> Vec<&str> {
    let mut arches: Vec<_> = input
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let (kind, name) = (fields.next()?, fields.next()?);
            if kind != "arch" || matches!(name, "all" | "noarch") {
                return None;
            }
            let priority = fields
                .next()
                .and_then(|n| n.parse::<i64>().ok())
                .unwrap_or(0);
            Some((std::cmp::Reverse(priority), name))
        })
        .collect();
    arches.sort_unstable();
    arches.into_iter().map(|(_, name)| name).collect()
}

pub(super) fn suffix(host: &str, distrib: &str) -> Option<&'static str> {
    let host = if distrib.contains("mipsel") || distrib.contains("mipsle") {
        "mipsel"
    } else if distrib.contains("mips64el") || distrib.contains("mips64le") {
        "mips64el"
    } else {
        host
    };
    Some(match host {
        "aarch64" => "arm64",
        s if s.starts_with("armv7") => "armv7",
        s if s.starts_with("armv6") => "armv6",
        "x86_64" => "amd64",
        "i386" | "i686" => "386",
        "mips" => "mips-softfloat",
        "mipsel" | "mipsle" => "mipsle-softfloat",
        "mips64" => "mips64",
        "mips64el" | "mips64le" => "mips64le",
        "riscv64" => "riscv64",
        "s390x" => "s390x",
        _ => return None,
    })
}

pub(super) fn release<'a>(input: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}='");
    input
        .lines()
        .find_map(|l| l.strip_prefix(&prefix)?.rsplit_once('\'').map(|p| p.0))
}

pub(super) fn series(ver: &str) -> Option<&str> {
    let (major, rest) = ver.split_once('.')?;
    let n = rest.bytes().take_while(u8::is_ascii_digit).count();
    (n > 0 && decimal(major).is_some()).then_some(&ver[..major.len() + 1 + n])
}

pub(super) fn package_version<'a>(name: &'a str, arch: &str) -> &'a str {
    let name = name
        .strip_suffix(".ipk")
        .or_else(|| name.strip_suffix(".apk"))
        .unwrap_or(name);
    let name = match name.split_once(['_', '-']) {
        Some(("zapret" | "zapret2" | "byedpi", v)) => v,
        _ => name,
    };
    if !arch.is_empty() {
        if let Some(v) = name
            .strip_suffix(arch)
            .and_then(|s| s.strip_suffix(['_', '-']))
        {
            return v;
        }
    }
    name
}

pub(super) fn bundle_version(name: &str, zapret2: bool) -> &str {
    let file = process::base(name);
    let Some(("zapret", rest)) = file.split_once('_').map(|(prefix, rest)| {
        (
            if zapret2 && prefix == "zapret2" {
                "zapret"
            } else {
                prefix
            },
            rest,
        )
    }) else {
        return "";
    };
    let Some((version, _)) = rest.split_once('_') else {
        return "";
    };
    version.trim_start_matches('v')
}

pub(super) fn normalize(value: &str, zapret: bool) -> &str {
    let mut v = value.strip_prefix('v').unwrap_or(value);
    if zapret {
        if let Some((ver, revision)) = v.rsplit_once("-r") {
            if decimal(revision).is_some() {
                v = ver;
            }
        }
    }
    v.split(['+', ' ', '\t', '\n', '\r'])
        .next()
        .unwrap_or_default()
}

pub(super) fn stable(v: &str) -> Option<[u64; 3]> {
    let mut parts = v.split('.');
    let result = [
        decimal(parts.next()?)?,
        decimal(parts.next()?)?,
        decimal(parts.next()?)?,
    ];
    parts.next().is_none().then_some(result)
}

pub(super) fn member_safe(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(['/', '-'])
        && !path.split(['/', '\\']).any(|p| p == "..")
        && !path.chars().any(char::is_control)
}

pub(super) fn zip<'a>(data: &'a str, component: &str, arch: &str, ext: &str) -> Option<&'a str> {
    let mut fallback = None;
    for path in data
        .lines()
        .filter_map(|s| s.split_ascii_whitespace().nth(3))
        .filter(|s| member_safe(s))
    {
        if ext == "apk" && path.starts_with(&format!("apk/{component}-")) && path.ends_with(".apk")
        {
            return Some(path);
        }
        if ext == "ipk" && path.starts_with(&format!("{component}_")) && path.ends_with(".ipk") {
            if !arch.is_empty() && path.ends_with(&format!("_{arch}.ipk")) {
                return Some(path);
            }
            fallback.get_or_insert(path);
        }
    }
    fallback
}
