//! Scoped interface to OpenWrt libuci. No borrowed C string or handle
//! escapes this crate. Prokop itself continues to forbid unsafe code.
#![deny(unsafe_op_in_unsafe_fn)]

mod sys;

use serde_json::{json, Value};
use std::{
    ffi::{CStr, CString},
    path::Path,
    ptr::{null, null_mut},
};

/// One package per context. Live packages use libuci's normal delta and
/// commit protocol. Imported byte snapshots never read or write any deltas.
pub struct Package {
    ctx: sys::Context,
    pkg: *mut sys::Package,
    name: String,
    live: bool,
}

impl Drop for Package {
    fn drop(&mut self) {
        // SAFETY: alloc_context returned this unique, non-null handle.
        unsafe { sys::uci_free_context(self.ctx) }
    }
}

fn valid(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

unsafe fn copy(s: sys::Str) -> String {
    // SAFETY: caller provides a live, NUL-terminated libuci string.
    unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
}

unsafe fn walk(head: &sys::List, mut visit: impl FnMut(*const sys::Element)) {
    // SAFETY: the head belongs to a live libuci list. Each next node
    // starts with a uci_element, and visit never mutates the list.
    let mut node = head.next;
    while !std::ptr::eq(node, head) {
        visit(node.cast());
        node = unsafe { (*node).next };
    }
}

fn value(option: &sys::OptionEntry) -> Value {
    // SAFETY: option is owned by a borrowed package. Its tag selects the
    // active union member and list entries hold their strings in e.name.
    unsafe {
        if option.kind == 0 {
            return Value::String(copy(option.v.string));
        }
        let mut items = Vec::new();
        walk(&option.v.list, |item| {
            items.push(Value::String(copy((*item).name)))
        });
        Value::Array(items)
    }
}

fn row(section: &sys::Section, index: Option<usize>) -> Value {
    // SAFETY: section and all options remain live throughout this read.
    unsafe {
        let mut item = json!({".anonymous":section.anonymous, ".type":copy(section.kind), ".name":copy(section.e.name)});
        if let Some(i) = index {
            item[".index"] = i.into();
        }
        walk(&section.options, |e| {
            item[copy((*e).name)] = value(&*e.cast())
        });
        item
    }
}

impl Package {
    fn allocate(name: &str, live: bool) -> Option<Self> {
        if !valid(&name.replace('-', "_")) {
            return None;
        }
        // Registration of the built-in file backend touches a static
        // list element. No backend registration or unloading is exposed.
        static REGISTER: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = REGISTER.lock().ok()?;
        // SAFETY: no arguments and a null result is never wrapped.
        let ctx = unsafe { sys::uci_alloc_context() };
        if ctx.is_null() {
            return None;
        }
        Some(Self {
            ctx,
            pkg: null_mut(),
            name: name.to_owned(),
            live,
        })
    }

    /// With an explicit directory libuci loads an absolute file, isolated
    /// from the router's /tmp/.uci instead of merging host changes.
    pub fn load(name: &str, directory: Option<&Path>) -> Option<Self> {
        let mut package = Self::allocate(name, true)?;
        let path = match directory {
            Some(root) => {
                // Even for an absolute path libuci creates its temporary
                // commit file in ctx->confdir. Keep both on the same fs.
                let root = root.canonicalize().ok()?;
                let dir = CString::new(root.as_os_str().as_encoded_bytes()).ok()?;
                // SAFETY: the context is live and libuci copies dir.
                if unsafe { sys::uci_set_confdir(package.ctx, dir.as_ptr()) } != 0 {
                    return None;
                }
                root.join(name)
            }
            None => Path::new(name).to_owned(),
        };
        let path = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
        // SAFETY: live context, path and output slot. The context owns pkg.
        let status = unsafe { sys::uci_load(package.ctx, path.as_ptr(), &mut package.pkg) };
        (status == 0 && !package.pkg.is_null()).then_some(package)
    }

    pub fn parse(name: &str, input: &[u8]) -> Option<Self> {
        if input.contains(&0) {
            return None;
        }
        let mut package = Self::allocate(name, false)?;
        let key = CString::new(name).ok()?;
        // SAFETY: mode "r" never modifies the buffer, which is borrowed
        // through fclose. uci_import consumes the stream synchronously.
        unsafe {
            let file = sys::fmemopen(input.as_ptr().cast_mut().cast(), input.len(), c"r".as_ptr());
            if file.is_null() {
                return None;
            }
            let result = sys::uci_import(package.ctx, file, key.as_ptr(), &mut package.pkg, true);
            let error = sys::ferror(file);
            let closed = sys::fclose(file);
            if result != 0 || error != 0 || closed != 0 || package.pkg.is_null() {
                return None;
            }
        }
        Some(package)
    }

    pub fn export(&mut self) -> Option<Vec<u8>> {
        let mut buf = null_mut();
        let mut len = 0;
        // SAFETY: open_memstream owns the allocation until fclose; after
        // that, copy only initialized bytes and release the buffer once.
        unsafe {
            let file = sys::open_memstream(&mut buf, &mut len);
            if file.is_null() {
                return None;
            }
            let status = sys::uci_export(self.ctx, file, self.pkg, false);
            let error = sys::ferror(file);
            let closed = sys::fclose(file);
            let result = (status == 0 && error == 0 && closed == 0 && !buf.is_null())
                .then(|| std::slice::from_raw_parts(buf.cast::<u8>(), len).to_owned());
            sys::free(buf.cast());
            result
        }
    }

    pub fn rows(&self, kind: Option<&str>) -> Vec<Value> {
        let mut rows = vec![];
        let mut index = 0;
        // SAFETY: the context owns the package and its sections. The
        // mutable methods require an exclusive borrow of this package.
        unsafe {
            walk(&(*self.pkg).sections, |e| {
                let section: &sys::Section = &*e.cast();
                if kind.is_none_or(|k| CStr::from_ptr(section.kind).to_bytes() == k.as_bytes()) {
                    rows.push(row(section, Some(index)));
                }
                index += 1;
            });
        }
        rows
    }

    // libuci tokenizes the path in place and retains pointers into it.
    // Finish the entire operation before dropping the backing buffer.
    fn lookup<T>(
        &mut self,
        path: &str,
        op: impl FnOnce(sys::Context, &mut sys::Lookup) -> T,
    ) -> Option<T> {
        if path.is_empty() || path.contains('=') || path.starts_with('.') || path.ends_with('.') {
            return None;
        }
        let mut key = CString::new(format!("{}.{path}", self.name))
            .ok()?
            .into_bytes_with_nul();
        let mut ptr = sys::Lookup::default();
        // SAFETY: key is writable and NUL terminated. op cannot expose
        // pointers to any public caller and must not re-enter this handle.
        let result =
            unsafe { sys::uci_lookup_ptr(self.ctx, &mut ptr, key.as_mut_ptr().cast(), true) };
        (result == 0 && ptr.package == self.pkg).then(|| op(self.ctx, &mut ptr))
    }

    pub fn get(&mut self, path: &str) -> Option<Value> {
        self.lookup(path, |_, ptr| {
            if ptr.flags & sys::COMPLETE == 0 {
                return None;
            }
            // SAFETY: a complete lookup resolved an option or a section.
            unsafe {
                if let Some(option) = ptr.option.as_ref() {
                    Some(value(option))
                } else {
                    ptr.section.as_ref().map(|s| Value::String(copy(s.kind)))
                }
            }
        })?
    }

    pub fn section(&mut self, name: &str) -> Option<Value> {
        if name.contains('.') {
            return None;
        }
        self.lookup(name, |_, ptr| {
            // SAFETY: a resolved section belongs to the live context.
            unsafe { ptr.section.as_ref() }.map(|s| row(s, None))
        })?
    }

    pub fn add(&mut self, kind: &str) -> Option<String> {
        if !valid(&kind.replace('-', "_")) {
            return None;
        }
        let kind = CString::new(kind).ok()?;
        let mut section = null_mut();
        // SAFETY: the live package receives a new section. Copy its
        // generated name before any subsequent edit can invalidate it.
        unsafe {
            let result = sys::uci_add_section(self.ctx, self.pkg, kind.as_ptr(), &mut section);
            (result == 0 && !section.is_null()).then(|| copy((*section).e.name))
        }
    }

    fn edit(&mut self, path: &str, value: Option<&str>, change: sys::Edit) -> bool {
        let Ok(value) = value.map(CString::new).transpose() else {
            return false;
        };
        self.lookup(path, |ctx, ptr| {
            if ptr.section.is_null() && (path.contains('.') || path.starts_with('@')) {
                return false;
            }
            ptr.value = value.as_ref().map_or(null(), |s| s.as_ptr());
            // SAFETY: change is a libuci edit on this lookup; libuci copies
            // values synchronously. No pointers are used after this call.
            unsafe { change(ctx, ptr) == 0 }
        })
        .unwrap_or(false)
    }

    pub fn set(&mut self, path: &str, value: &str) -> bool {
        self.edit(path, Some(value), sys::uci_set)
    }
    pub fn append(&mut self, path: &str, value: &str) -> bool {
        path.contains('.') && self.edit(path, Some(value), sys::uci_add_list)
    }
    pub fn remove(&mut self, path: &str) -> bool {
        self.edit(path, None, sys::uci_delete)
    }
    pub fn rename(&mut self, section: &str, name: &str) -> bool {
        valid(name)
            && !section.contains('.')
            && self.get(name).is_none()
            && self.edit(section, Some(name), sys::uci_rename)
    }

    /// A commit may reload or invalidate the package even on error.
    /// Consume it so subsequent reads must acquire a new handle.
    pub fn commit(mut self) -> bool {
        // SAFETY: package belongs to ctx and is not used after this call.
        self.live && unsafe { sys::uci_commit(self.ctx, &mut self.pkg, false) == 0 }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn isolated_package_roundtrip() {
        let mut config = Package::parse(
            "test",
            b"config settings 's'\n option key 'initial'\nconfig rule\n list names 'one two'\n",
        )
        .unwrap();
        assert_eq!(config.get("s.key"), Some(json!("initial")));
        assert_eq!(config.get("@rule[0].names"), Some(json!(["one two"])));
        assert!(config.set("s.key", "a'b=\"c\"\nd"));
        assert!(config.append("@rule[0].names", "three"));
        assert!(config.rename("s", "settings"));
        assert!(!config.rename("settings", "not valid"));
        assert!(!config.set("settings.x=y", "bad"));
        assert!(!config.set("missing.key", "bad"));
        assert!(!config.set("settings.key", "bad\0value"));
        let added = config.add("rule").unwrap();
        assert!(config.set(&format!("{added}.x"), "temp"));
        assert!(config.remove("@rule[1].x"));
        let mut parsed = Package::parse("test", &config.export().unwrap()).unwrap();
        assert_eq!(parsed.get("settings.key"), Some(json!("a'b=\"c\"\nd")));
        assert_eq!(
            parsed.get("@rule[0].names"),
            Some(json!(["one two", "three"]))
        );
        assert_eq!(parsed.get("@rule[1].x"), None);
        assert_eq!(parsed.rows(Some("rule")).len(), 2);
        assert_eq!(parsed.rows(None).len(), 3);
        assert!(!parsed.commit());
        assert!(Package::parse("test", b"not a UCI file").is_none());
    }
}
