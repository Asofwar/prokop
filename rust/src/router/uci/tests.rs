use super::*;
use std::os::unix::fs::symlink;

#[test]
fn private_edit_resists_races_and_keeps_symlinks() {
    let dir = env::temp_dir().join(format!("prokop-uci-{}", stamp()));
    fs::create_dir(&dir).unwrap();
    let file = dir.join("real");
    let link = dir.join("dhcp");
    let path = link.to_str().unwrap();
    let key = "dhcp.@dnsmasq[0].server";
    fs::write(&file, "config dnsmasq\n list server 'one two'\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    symlink(&file, &link).unwrap();
    let mut first = Cursor::default();
    let mut second = Cursor::default();
    assert!(first.open("dhcp", path) && second.open("dhcp", path));
    assert!(first.add_list(key, "three").unwrap() && second.delete(key).unwrap());
    assert!(first.save());
    assert!(!second.save() && second.conflict);
    assert!(link.is_symlink());
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(second.open("dhcp", path));
    assert_eq!(second.value(key), Some(json!(["one two", "three"])));
    assert!(second.set(key, json!(["one two", "three"])).unwrap());
    assert!(!second.changed() && second.save());
    assert!(first.open("dhcp", path));
    assert!(first.delete(key).unwrap());
    assert!(!first.set("dhcp.missing.option", "bad").unwrap());
    assert!(!first.save());
    assert!(second.open("dhcp", path));
    assert_eq!(second.get(key).unwrap(), "one two three");
    fs::remove_file(link).unwrap();
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}

fn cursor() -> Cursor {
    let data = b"config dnsmasq\n list server '1.1.1.1'\n list server '8.8.8.8'\nconfig dnsmasq\n option server '9.9.9.9'\n";
    let mut cursor = Cursor::default();
    cursor.packages.insert(
        "dhcp".into(),
        Data::Uci(Package::parse("dhcp", data).unwrap()),
    );
    cursor
}

#[test]
fn selectors_resolve_the_right_section() -> Result<()> {
    let mut db = cursor();
    let key = "dhcp.@dnsmasq[0].server";
    let first = db.section("dhcp", "@dnsmasq[0]").s(".name");
    assert!(!first.is_empty());
    assert_eq!(db.get(key)?, "1.1.1.1 8.8.8.8");
    assert!(db.set("dhcp.@dnsmasq[0].noresolv", "1")?);
    assert_eq!(db.get(&format!("dhcp.{first}.noresolv"))?, "1");
    assert!(db.delete(key)?);
    assert!(db.delete(key)?);
    assert!(db.add_list(key, "192.0.2.1")?);
    assert!(db.add_list(key, "1.1.1.1")?);
    assert_eq!(
        db.get(&format!("dhcp.{first}.server"))?,
        "192.0.2.1 1.1.1.1"
    );
    assert!(db.del_list(key, "192.0.2.1")?);
    assert_eq!(db.get(key)?, "1.1.1.1");
    assert!(db.set(key, json!([]))?);
    assert!(!db.exists(key)?);
    assert_eq!(db.get("dhcp.@dnsmasq[1].server")?, "9.9.9.9");
    Ok(())
}

#[test]
fn unresolved_selector_is_not_an_absent_option() -> Result<()> {
    let mut db = cursor();
    let key = "dhcp.@dnsmasq[9].server";
    assert!(!db.set(key, "bad")?);
    assert!(!db.add_list(key, "bad")?);
    assert!(!db.del_list(key, "bad")?);
    assert!(!db.rename("dhcp.@dnsmasq[9]", "bad")?);
    assert!(!db.delete(key)?);
    assert_eq!(db.rows("dhcp", None).len(), 2);
    Ok(())
}
