//! Only the distribution's Hunspell C API and installed UTF-8 dictionaries.
//! No plugin discovery, user dictionaries, executables, or search paths.
use super::worker::Dictionary;
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    fs,
    io::{BufRead, BufReader, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    ptr::NonNull,
};

const LIBRARIES: &[&str] = &[
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/usr/lib/arm-linux-gnueabihf",
    "/usr/lib/i386-linux-gnu",
    "/usr/lib/riscv64-linux-gnu",
    "/usr/lib64",
    "/usr/lib",
];
const DICTIONARIES: &[&str] = &[
    "/usr/share/hunspell",
    "/usr/share/myspell/dicts",
    "/usr/share/myspell",
];

fn system_file(dir: &str, name: &str, allowed: &[&str]) -> Option<PathBuf> {
    let path = Path::new(dir).join(name).canonicalize().ok()?;
    if !allowed.contains(&path.parent()?.to_str()?) || !path.is_file() {
        return None;
    }
    // Allow distro-managed aliases whose resolved files are still in the
    // expected system directories. Reject writable files and ancestors.
    for part in path.ancestors() {
        let metadata = part.symlink_metadata().ok()?;
        if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 || metadata.is_symlink() {
            return None;
        }
    }
    Some(path)
}

fn load() -> Option<Library> {
    LIBRARIES.iter().find_map(|dir| {
        let file = system_file(dir, "libhunspell-1.7.so.0", LIBRARIES)?;
        let version = file
            .file_name()?
            .to_str()?
            .strip_prefix("libhunspell-1.7.so.")?;
        if version.is_empty() || !version.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
            return None;
        }
        // SAFETY: The absolute path is a system-owned versioned library.
        unsafe { Library::new(file) }.ok()
    })
}

type Handle = *mut c_void;
type Create = unsafe extern "C" fn(*const c_char, *const c_char) -> Handle;
type Destroy = unsafe extern "C" fn(Handle);
type Spell = unsafe extern "C" fn(Handle, *const c_char) -> c_int;
type Encoding = unsafe extern "C" fn(Handle) -> *const c_char;

pub(super) struct Checker {
    handle: NonNull<c_void>,
    spell: Spell,
    destroy: Destroy,
    language: String,
    _library: Library,
}

fn files(dir: &str, language: &str) -> Option<(CString, CString)> {
    let aff = system_file(dir, &format!("{language}.aff"), DICTIONARIES)?;
    let dic = system_file(dir, &format!("{language}.dic"), DICTIONARIES)?;
    // Hunspell can return a handle even if it could not read the word list.
    if fs::File::open(&aff).ok()?.metadata().ok()?.len() == 0 {
        return None;
    }
    let mut count = String::new();
    BufReader::new(fs::File::open(&dic).ok()?.take(128))
        .read_line(&mut count)
        .ok()?;
    if count
        .trim_start_matches('\u{feff}')
        .trim()
        .parse::<usize>()
        .ok()?
        == 0
    {
        return None;
    }
    Some((
        CString::new(aff.to_str()?).ok()?,
        CString::new(dic.to_str()?).ok()?,
    ))
}

pub(super) fn open() -> Option<Checker> {
    let library = load()?;
    // SAFETY: These are the four public Hunspell 1.7 C signatures.
    // The checker owns the library for the entire lifetime of the handle.
    let (create, destroy, spell, encoding) = unsafe {
        (
            *library.get::<Create>(b"Hunspell_create\0").ok()?,
            *library.get::<Destroy>(b"Hunspell_destroy\0").ok()?,
            *library.get::<Spell>(b"Hunspell_spell\0").ok()?,
            *library
                .get::<Encoding>(b"Hunspell_get_dic_encoding\0")
                .ok()?,
        )
    };
    let names = gtk::glib::language_names();
    for language in super::locales(names.iter().map(|s| s.as_str())) {
        for dir in DICTIONARIES {
            let Some((aff, dic)) = files(dir, &language) else {
                continue;
            };
            // SAFETY: Both absolute C strings live through construction.
            // The encoding string belongs to the live dictionary.
            unsafe {
                let Some(handle) = NonNull::new(create(aff.as_ptr(), dic.as_ptr())) else {
                    continue;
                };
                let charset = encoding(handle.as_ptr());
                if !charset.is_null()
                    && CStr::from_ptr(charset)
                        .to_bytes()
                        .eq_ignore_ascii_case(b"UTF-8")
                {
                    return Some(Checker {
                        handle,
                        spell,
                        destroy,
                        language,
                        _library: library,
                    });
                }
                destroy(handle.as_ptr());
            }
        }
    }
    None
}

impl Dictionary for Checker {
    fn language(&self) -> &str {
        &self.language
    }
    fn wrong(&mut self, word: &str) -> Option<bool> {
        let word = CString::new(word).ok()?;
        // SAFETY: A single worker owns this live handle and terminated UTF-8 word.
        let status = unsafe { (self.spell)(self.handle.as_ptr(), word.as_ptr()) };
        (status >= 0).then_some(status == 0)
    }
}

impl Drop for Checker {
    fn drop(&mut self) {
        // SAFETY: The handle is owned here and the library is still loaded.
        unsafe { (self.destroy)(self.handle.as_ptr()) };
    }
}
