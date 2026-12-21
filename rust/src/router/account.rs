use super::*;
#[derive(Copy, Clone, Eq, PartialEq)]
pub(super) struct Ids {
    pub uid: u32,
    pub gid: u32,
}

pub(super) fn account(passwd: &str, user: &str) -> Option<Ids> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        if fields.next()? != user {
            return None;
        }
        fields.next()?;
        Some(Ids {
            uid: fields.next()?.parse().ok()?,
            gid: fields.next()?.parse().ok()?,
        })
    })
}

// OpenWrt implements account writes in /lib/functions.sh. Pass all fields
// as positional arguments and verify the resulting account before chown.
pub(super) fn ensure_user(user: &str, title: &str, home: &str) -> Option<Ids> {
    let passwd_path = env_or("PROKOP_PASSWD_FILE", "/etc/passwd");
    let passwd = read(&passwd_path);
    if let Some(ids) = account(&passwd, user) {
        return (ids.uid != 0 && ids.gid != 0).then_some(ids);
    }
    let groups = read(env_or("PROKOP_GROUP_FILE", "/etc/group"));
    let taken = |s: &str, n: u32| {
        s.lines()
            .any(|l| l.split(':').nth(2).and_then(|v| v.parse::<u32>().ok()) == Some(n))
    };
    let gid = groups.lines().find(|l| l.split(':').next() == Some(user));
    let id = if let Some(line) = gid {
        line.split(':')
            .nth(2)?
            .parse::<u32>()
            .ok()
            .filter(|&n| n != 0 && !taken(&passwd, n))?
    } else {
        (65536..=69632).find(|&n| !taken(&passwd, n) && !taken(&groups, n))?
    };
    let functions = env_or("PROKOP_FUNCTIONS_SH", "/lib/functions.sh");
    let create = r#". "$1" && { [ "$6" = 1 ] || group_add "$2" "$3"; } && user_add "$2" "$3" "$3" "$4" "$5" /bin/false"#;
    quiet(
        "sh",
        &[
            "-c",
            create,
            "sh",
            &functions,
            user,
            &id.to_string(),
            title,
            home,
            if gid.is_some() { "1" } else { "0" },
        ],
    );
    account(&read(passwd_path), user).filter(|ids| ids.uid == id && ids.gid == id)
}
