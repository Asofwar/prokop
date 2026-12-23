//! Private subset of uci.h for the pinned, non-debug libuci archive.
//! The opaque context, FILE and backend internals are only passed through.
//! Lists are intrusive: the element is the first field of each list item.
use std::ffi::{c_char, c_int, c_uint, c_void};

pub type Context = *mut c_void;
pub type File = *mut c_void;
pub type Str = *const c_char;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct List {
    pub next: *const List,
    prev: *const List,
}

#[repr(C)]
pub struct Element {
    list: List,
    kind: c_uint,
    pub name: Str,
}

#[repr(C)]
pub struct Package {
    pub e: Element,
    pub sections: List,
    // Only use this prefix through a pointer. libuci owns the allocation.
}

#[repr(C)]
pub struct Section {
    pub e: Element,
    pub options: List,
    package: *mut Package,
    pub anonymous: bool,
    pub kind: Str,
}

#[repr(C)]
pub union Data {
    pub list: List,
    pub string: Str,
}

#[repr(C)]
pub struct OptionEntry {
    pub e: Element,
    section: *mut Section,
    pub kind: c_uint,
    pub v: Data,
}

#[repr(C)]
#[derive(Default)]
pub struct Lookup {
    target: c_uint,
    pub flags: c_uint,
    pub package: *mut Package,
    pub section: *mut Section,
    pub option: *mut OptionEntry,
    last: *mut Element,
    package_name: Str,
    section_name: Str,
    option_name: Str,
    pub value: Str,
}

pub const COMPLETE: c_uint = 2;
pub type Edit = unsafe extern "C" fn(Context, *mut Lookup) -> c_int;
unsafe extern "C" {
    pub fn uci_alloc_context() -> Context;
    pub fn uci_free_context(ctx: Context);
    pub fn uci_set_confdir(ctx: Context, directory: Str) -> c_int;
    pub fn uci_load(ctx: Context, name: Str, out: *mut *mut Package) -> c_int;
    pub fn uci_import(
        ctx: Context,
        fp: File,
        name: Str,
        out: *mut *mut Package,
        single: bool,
    ) -> c_int;
    pub fn uci_export(ctx: Context, fp: File, package: *mut Package, header: bool) -> c_int;
    pub fn uci_lookup_ptr(
        ctx: Context,
        ptr: *mut Lookup,
        path: *mut c_char,
        extended: bool,
    ) -> c_int;
    pub fn uci_add_section(
        ctx: Context,
        package: *mut Package,
        kind: Str,
        out: *mut *mut Section,
    ) -> c_int;
    pub fn uci_set(ctx: Context, ptr: *mut Lookup) -> c_int;
    pub fn uci_rename(ctx: Context, ptr: *mut Lookup) -> c_int;
    pub fn uci_add_list(ctx: Context, ptr: *mut Lookup) -> c_int;
    pub fn uci_delete(ctx: Context, ptr: *mut Lookup) -> c_int;
    pub fn uci_commit(ctx: Context, package: *mut *mut Package, overwrite: bool) -> c_int;

    pub fn fmemopen(buffer: *mut c_void, len: usize, mode: Str) -> File;
    pub fn open_memstream(buffer: *mut *mut c_char, len: *mut usize) -> File;
    pub fn ferror(stream: File) -> c_int;
    pub fn fclose(stream: File) -> c_int;
    pub fn free(p: *mut c_void);
}
