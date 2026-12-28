//! Auditable runtime-loaded adapter over the bundled libvips shared library.
//!
//! See ADR 0001. Every `unsafe` block in the workspace that touches libvips is in this
//! crate. Invariants:
//!
//! - `Vips` is a process-wide singleton created by [`Vips::load`]; libvips is initialised
//!   once and never shut down while any [`Image`] exists (the singleton is leaked on purpose).
//! - An [`Image`] owns exactly one GObject reference and releases it on drop.
//! - All strings passed to libvips are NUL-terminated `CString`s that outlive the call.
//! - Operation calls go through the GObject property API; libvips validates every argument
//!   name, type and range itself and reports through its error buffer, which we convert to
//!   [`DoError`] and clear.
//! - `Image` is `Send` (GObject ref counting is atomic; libvips operations are thread-safe on
//!   immutable images). It is deliberately **not** `Sync`: metadata setters mutate the image.

#![warn(missing_docs)]

pub mod ffi;

use do_types::error::{DoError, DoResult, ErrorCode};
use ffi::*;
use libc::{c_char, c_int, c_void, size_t};
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::OnceLock;

/// Loaded libvips instance (singleton).
pub struct Vips {
    _lib: libloading::Library,
    _gobject: libloading::Library,
    _glib: libloading::Library,
    v: VipsFns,
    g: GObjectFns,
    gl: GLibFns,
    lib_path: PathBuf,
    image_type: GType,
    array_double_type: GType,
    array_int_type: GType,
    blob_type: GType,
}

// SAFETY: all fields are function pointers or owned library handles; libvips is designed
// for concurrent use from multiple threads after `vips_init`.
unsafe impl Send for Vips {}
unsafe impl Sync for Vips {}

/// The one loaded libvips. **Only a successful load is memoised**: caching a failure
/// would let a single probe against a wrong directory — a capability probe, a test that
/// checks the "engine missing" path — permanently disable libvips for the rest of the
/// process, which is a much worse failure than retrying a load that will fail again
/// cheaply. `LOADING` serialises concurrent first attempts.
static INSTANCE: OnceLock<Vips> = OnceLock::new();
static LOADING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn cstr(s: &str) -> DoResult<CString> {
    CString::new(s).map_err(|_| DoError::internal("string contains NUL byte"))
}

#[cfg(target_os = "windows")]
fn library_file_names() -> (&'static str, &'static str, &'static str) {
    (
        "libvips-42.dll",
        "libgobject-2.0-0.dll",
        "libglib-2.0-0.dll",
    )
}
#[cfg(target_os = "macos")]
fn library_file_names() -> (&'static str, &'static str, &'static str) {
    (
        "libvips.42.dylib",
        "libgobject-2.0.0.dylib",
        "libglib-2.0.0.dylib",
    )
}
#[cfg(all(unix, not(target_os = "macos")))]
fn library_file_names() -> (&'static str, &'static str, &'static str) {
    ("libvips.so.42", "libgobject-2.0.so.0", "libglib-2.0.so.0")
}

#[cfg(target_os = "windows")]
mod win {
    use libc::c_void;
    extern "system" {
        pub fn AddDllDirectory(new_directory: *const u16) -> *mut c_void;
        pub fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
    }
    pub const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    pub const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
    pub const LOAD_LIBRARY_SEARCH_USER_DIRS: u32 = 0x0000_0400;
}

/// Register the bundle directory as a DLL search directory for the whole process.
///
/// libvips loads its optional loaders (`vips-modules-8.18/*.dll`) with GModule, which uses a
/// plain `LoadLibrary`; without this the modules cannot find their dependencies. As a side
/// effect the process no longer searches the current directory or `PATH` for DLLs, which is
/// the recommended hardening against DLL planting.
#[cfg(target_os = "windows")]
fn register_dll_directory(bin_dir: &Path) {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = bin_dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: valid NUL-terminated UTF-16 path; both APIs are documented Win32 (Win8+/KB2533623).
    unsafe {
        win::SetDefaultDllDirectories(
            win::LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | win::LOAD_LIBRARY_SEARCH_USER_DIRS,
        );
        win::AddDllDirectory(wide.as_ptr());
    }
}
#[cfg(not(target_os = "windows"))]
fn register_dll_directory(_bin_dir: &Path) {}

/// Path of a bundled library, or its bare name when the bundle does not carry it.
///
/// Only the Linux bundle omits GLib: WebKitGTK already requires the system copy, and libvips
/// is linked against that one, so a second GLib in the process would be a conflict. Windows
/// and macOS always ship it, and there a missing file must stay an error.
fn bundled_or_system(bin_dir: &Path, name: &str) -> PathBuf {
    let bundled = bin_dir.join(name);
    if cfg!(target_os = "linux") && !bundled.is_file() {
        PathBuf::from(name)
    } else {
        bundled
    }
}

unsafe fn open_library(path: &Path) -> Result<libloading::Library, String> {
    #[cfg(target_os = "windows")]
    {
        // Dependent DLLs resolve from the DLL's own directory, the registered user dirs and the
        // normal safe locations only.
        const FLAGS: u32 = win::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
            | win::LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
            | win::LOAD_LIBRARY_SEARCH_USER_DIRS;
        libloading::os::windows::Library::load_with_flags(path, FLAGS)
            .map(Into::into)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "windows"))]
    {
        libloading::Library::new(path).map_err(|e| e.to_string())
    }
}

impl Vips {
    /// Load libvips from `bin_dir` (the directory containing the shared libraries) and
    /// initialise it. Subsequent calls return the same instance regardless of `bin_dir`.
    pub fn load(bin_dir: &Path) -> DoResult<&'static Vips> {
        if let Some(v) = INSTANCE.get() {
            return Ok(v);
        }
        let _guard = LOADING.lock();
        // Another thread may have won the race while this one waited for the lock.
        if let Some(v) = INSTANCE.get() {
            return Ok(v);
        }
        let vips = Self::load_inner(bin_dir)?;
        // `set` can only fail if another thread stored one first, which the lock prevents;
        // either way the stored instance is the one to return.
        let _ = INSTANCE.set(vips);
        INSTANCE
            .get()
            .ok_or_else(|| DoError::internal("libvips loaded but could not be stored"))
    }

    /// The instance if already loaded.
    pub fn get() -> Option<&'static Vips> {
        INSTANCE.get()
    }

    fn load_inner(bin_dir: &Path) -> DoResult<Vips> {
        let (vips_name, gobject_name, glib_name) = library_file_names();
        let lib_path = bin_dir.join(vips_name);
        let unavailable = |what: &str, e: String| {
            DoError::new(
                ErrorCode::UnsupportedByEngine,
                format!("libvips unavailable: {what}"),
            )
            .with_detail(format!("{} — {e}", lib_path.display()))
        };
        // SAFETY: loading a shared library runs its initialisers; these are the libvips bundle
        // libraries we ship and verified by hash. Symbol signatures below match vips/vips.h
        // and gobject headers for the pinned versions (8.18 / GLib 2.89).
        register_dll_directory(bin_dir);
        unsafe {
            let glib = open_library(&bundled_or_system(bin_dir, glib_name))
                .map_err(|e| unavailable("glib", e))?;
            let gobject = open_library(&bundled_or_system(bin_dir, gobject_name))
                .map_err(|e| unavailable("gobject", e))?;
            let lib = open_library(&lib_path).map_err(|e| unavailable("libvips", e))?;
            let v = VipsFns::load(&lib).map_err(|e| unavailable("symbols", e))?;
            let g = GObjectFns::load(&gobject).map_err(|e| unavailable("gobject symbols", e))?;
            let gl = GLibFns::load(&glib).map_err(|e| unavailable("glib symbols", e))?;

            let argv0 = CString::new("detail-oriented").unwrap();
            if (v.vips_init)(argv0.as_ptr()) != 0 {
                let msg = CStr::from_ptr((v.vips_error_buffer)())
                    .to_string_lossy()
                    .into_owned();
                (v.vips_error_clear)();
                return Err(unavailable("vips_init failed", msg));
            }
            // Operation cache: bounded; we manage our own caching at a higher level.
            (v.vips_cache_set_max)(64);
            (v.vips_cache_set_max_mem)(256 * 1024 * 1024);
            (v.vips_cache_set_max_files)(64);

            let image_type = (v.vips_image_get_type)();
            let array_double_type = (v.vips_array_double_get_type)();
            let array_int_type = (v.vips_array_int_get_type)();
            let blob_type = (v.vips_blob_get_type)();

            Ok(Vips {
                _lib: lib,
                _gobject: gobject,
                _glib: glib,
                v,
                g,
                gl,
                lib_path,
                image_type,
                array_double_type,
                array_int_type,
                blob_type,
            })
        }
    }

    /// Path of the loaded libvips library.
    pub fn library_path(&self) -> &Path {
        &self.lib_path
    }

    /// (major, minor, micro) reported by the library at runtime.
    pub fn version(&self) -> (i32, i32, i32) {
        // SAFETY: plain query.
        unsafe {
            (
                (self.v.vips_version)(0),
                (self.v.vips_version)(1),
                (self.v.vips_version)(2),
            )
        }
    }

    /// Version string "8.18.6".
    pub fn version_string(&self) -> String {
        let (a, b, c) = self.version();
        format!("{a}.{b}.{c}")
    }

    /// Set libvips' worker thread count for this process.
    pub fn set_concurrency(&self, n: i32) {
        // SAFETY: plain setter.
        unsafe { (self.v.vips_concurrency_set)(n.max(1)) }
    }

    /// Current concurrency.
    pub fn concurrency(&self) -> i32 {
        // SAFETY: plain getter.
        unsafe { (self.v.vips_concurrency_get)() }
    }

    /// Drain libvips' error buffer into a `DoError` with the given code and clear it.
    fn take_error(&self, code: ErrorCode, context: &str) -> DoError {
        // SAFETY: error buffer is a valid C string owned by libvips until cleared.
        let msg = unsafe {
            let p = (self.v.vips_error_buffer)();
            let s = if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().trim().to_owned()
            };
            (self.v.vips_error_clear)();
            s
        };
        let code = classify(code, &msg);
        DoError::new(code, format!("{context}: {}", first_line(&msg))).with_detail(msg)
    }

    /// True if a loader exists for this file (by sniffing content, then suffix).
    pub fn find_loader(&self, path: &Path) -> Option<String> {
        let c = cstr(&path.to_string_lossy()).ok()?;
        // SAFETY: valid C string.
        unsafe {
            let p = (self.v.vips_foreign_find_load)(c.as_ptr());
            (self.v.vips_error_clear)();
            if p.is_null() {
                None
            } else {
                Some(CStr::from_ptr(p).to_string_lossy().into_owned())
            }
        }
    }

    /// True if a loader exists for this buffer.
    pub fn find_loader_buffer(&self, data: &[u8]) -> Option<String> {
        // SAFETY: buffer pointer/len are valid for the call.
        unsafe {
            let p =
                (self.v.vips_foreign_find_load_buffer)(data.as_ptr() as *const c_void, data.len());
            (self.v.vips_error_clear)();
            if p.is_null() {
                None
            } else {
                Some(CStr::from_ptr(p).to_string_lossy().into_owned())
            }
        }
    }

    /// Nickname of the saver for a suffix like ".heic" (or None if this build cannot save it).
    pub fn find_saver(&self, suffix: &str) -> Option<String> {
        let c = cstr(&format!("x{suffix}")).ok()?;
        // SAFETY: valid C string.
        unsafe {
            let p = (self.v.vips_foreign_find_save)(c.as_ptr());
            (self.v.vips_error_clear)();
            if p.is_null() {
                None
            } else {
                Some(CStr::from_ptr(p).to_string_lossy().into_owned())
            }
        }
    }

    /// True if the operation exists in this build (e.g. "heifsave", "jxlload").
    pub fn has_operation(&self, name: &str) -> bool {
        let base = CString::new("VipsOperation").unwrap();
        let Ok(c) = cstr(name) else { return false };
        // SAFETY: valid C strings.
        unsafe {
            let t = (self.v.vips_type_find)(base.as_ptr(), c.as_ptr());
            (self.v.vips_error_clear)();
            t != 0
        }
    }

    /// Load an image from a file. `options` is a libvips option string without brackets,
    /// e.g. `"n=-1,access=sequential"`; it is appended as `path[options]`.
    pub fn image_from_file(&'static self, path: &Path, options: &str) -> DoResult<Image> {
        let inputs = vec![("filename", Arg::Str(path.to_string_lossy().into_owned()))];
        let loader = self.find_loader(path).ok_or_else(|| {
            self.take_error(ErrorCode::UnrecognizedInput, "no libvips loader for file")
        })?;
        let outs = self.call(&loader, &inputs, options, &["out"])?;
        outs.into_iter()
            .next()
            .and_then(Out::into_image)
            .ok_or_else(|| DoError::internal("loader produced no image"))
    }

    /// Load an image from a memory buffer using the sniffed loader.
    pub fn image_from_buffer(&'static self, data: &[u8], options: &str) -> DoResult<Image> {
        let loader = self.find_loader_buffer(data).ok_or_else(|| {
            self.take_error(ErrorCode::UnrecognizedInput, "no libvips loader for buffer")
        })?;
        let outs = self.call(
            &loader,
            &[("buffer", Arg::Blob(data.to_vec()))],
            options,
            &["out"],
        )?;
        outs.into_iter()
            .next()
            .and_then(Out::into_image)
            .ok_or_else(|| DoError::internal("loader produced no image"))
    }

    /// Wrap raw interleaved samples (copied) as an image.
    pub fn image_from_memory(
        &'static self,
        data: &[u8],
        width: i32,
        height: i32,
        bands: i32,
        format: BandFormat,
    ) -> DoResult<Image> {
        let expected = width as usize * height as usize * bands as usize * format.size();
        if data.len() != expected || width <= 0 || height <= 0 || bands <= 0 {
            return Err(DoError::internal(format!(
                "image_from_memory: {} bytes given, {expected} expected for {width}x{height}x{bands} {format:?}",
                data.len()
            )));
        }
        // SAFETY: libvips copies `data`; dimensions validated above.
        let p = unsafe {
            (self.v.vips_image_new_from_memory_copy)(
                data.as_ptr() as *const c_void,
                data.len(),
                width,
                height,
                bands,
                format as c_int,
            )
        };
        if p.is_null() {
            return Err(self.take_error(ErrorCode::Internal, "vips_image_new_from_memory_copy"));
        }
        Ok(Image { ptr: p, vips: self })
    }

    /// Generic operation call.
    ///
    /// `inputs` are set through GObject properties with explicit types; `options` is a
    /// libvips option string (`"kernel=lanczos3,vscale=0.5"`) parsed by libvips, which is
    /// how enums/flags/required-enum arguments are passed; `outputs` names the output
    /// arguments to read back, in order.
    pub fn call(
        &'static self,
        op_name: &str,
        inputs: &[(&str, Arg)],
        options: &str,
        outputs: &[&str],
    ) -> DoResult<Vec<Out>> {
        let c_name = cstr(op_name)?;
        // SAFETY: the sequence below follows libvips' documented manual-operation protocol:
        // new → set properties → build (cache) → read outputs → unref outputs → unref.
        // Every pointer is checked before use and every GValue is unset.
        unsafe {
            let op = (self.v.vips_operation_new)(c_name.as_ptr());
            if op.is_null() {
                return Err(self.take_error(
                    ErrorCode::UnsupportedByEngine,
                    &format!("libvips has no operation '{op_name}'"),
                ));
            }
            let gobj = op as *mut GObject;

            for (name, arg) in inputs {
                let c_arg = cstr(name)?;
                let mut gv = GValue::ZERO;
                self.init_gvalue_from_arg(&mut gv, arg)?;
                (self.g.g_object_set_property)(gobj, c_arg.as_ptr(), &gv);
                (self.g.g_value_unset)(&mut gv);
            }

            if !options.is_empty() {
                let c_opts = cstr(options)?;
                if (self.v.vips_object_set_from_string)(op as *mut c_void, c_opts.as_ptr()) != 0 {
                    let e = self.take_error(
                        ErrorCode::ParameterOutOfRange,
                        &format!("{op_name}: invalid options '{options}'"),
                    );
                    (self.v.vips_object_unref_outputs)(op as *mut c_void);
                    (self.g.g_object_unref)(op as *mut c_void);
                    return Err(e);
                }
            }

            let built = (self.v.vips_cache_operation_build)(op);
            if built.is_null() {
                let e = self.take_error(
                    ErrorCode::Internal,
                    &format!("libvips operation '{op_name}' failed"),
                );
                (self.v.vips_object_unref_outputs)(op as *mut c_void);
                (self.g.g_object_unref)(op as *mut c_void);
                return Err(e);
            }
            (self.g.g_object_unref)(op as *mut c_void);

            let mut result = Vec::with_capacity(outputs.len());
            let mut err = None;
            for name in outputs {
                let c_out = cstr(name)?;
                let mut gv = GValue::ZERO;
                (self.g.g_object_get_property)(built as *mut GObject, c_out.as_ptr(), &mut gv);
                match self.read_gvalue(&gv) {
                    Ok(o) => result.push(o),
                    Err(e) => {
                        err = Some(e);
                    }
                }
                (self.g.g_value_unset)(&mut gv);
                if err.is_some() {
                    break;
                }
            }
            (self.v.vips_object_unref_outputs)(built as *mut c_void);
            (self.g.g_object_unref)(built as *mut c_void);
            match err {
                Some(e) => Err(e),
                None => Ok(result),
            }
        }
    }

    unsafe fn init_gvalue_from_arg(&self, gv: &mut GValue, arg: &Arg) -> DoResult<()> {
        match arg {
            Arg::Int(i) => {
                (self.g.g_value_init)(gv, G_TYPE_INT);
                (self.g.g_value_set_int)(gv, *i);
            }
            Arg::Double(d) => {
                (self.g.g_value_init)(gv, G_TYPE_DOUBLE);
                (self.g.g_value_set_double)(gv, *d);
            }
            Arg::Bool(b) => {
                (self.g.g_value_init)(gv, G_TYPE_BOOLEAN);
                (self.g.g_value_set_boolean)(gv, *b as c_int);
            }
            Arg::Str(s) => {
                let c = cstr(s)?;
                (self.g.g_value_init)(gv, G_TYPE_STRING);
                (self.g.g_value_set_string)(gv, c.as_ptr()); // copies
            }
            Arg::Image(img) => {
                (self.g.g_value_init)(gv, self.image_type);
                (self.g.g_value_set_object)(gv, img.ptr as *mut c_void); // adds a ref
            }
            Arg::Images(_imgs) => {
                return Err(DoError::internal(
                    "Arg::Images is not supported by this adapter; use two-input calls (bandjoin/arrayjoin via options) instead",
                ));
            }
            Arg::ArrayDouble(v) => {
                let arr = (self.v.vips_array_double_new)(v.as_ptr(), v.len() as c_int);
                (self.g.g_value_init)(gv, self.array_double_type);
                (self.g.g_value_set_boxed)(gv, arr as *const c_void); // copies the boxed ref
                (self.v.vips_area_unref)(arr);
            }
            Arg::ArrayInt(v) => {
                let arr = (self.v.vips_array_int_new)(v.as_ptr(), v.len() as c_int);
                (self.g.g_value_init)(gv, self.array_int_type);
                (self.g.g_value_set_boxed)(gv, arr as *const c_void);
                (self.v.vips_area_unref)(arr);
            }
            Arg::Blob(b) => {
                let blob = (self.v.vips_blob_copy)(b.as_ptr() as *const c_void, b.len());
                (self.g.g_value_init)(gv, self.blob_type);
                (self.g.g_value_set_boxed)(gv, blob as *const c_void);
                (self.v.vips_area_unref)(blob);
            }
        }
        Ok(())
    }

    unsafe fn read_gvalue(&'static self, gv: &GValue) -> DoResult<Out> {
        let t = gv.g_type;
        if t == G_TYPE_INVALID {
            return Err(DoError::internal("output argument has no value"));
        }
        if t == self.image_type || (self.g.g_type_is_a)(t, self.image_type) != 0 {
            let p = (self.g.g_value_get_object)(gv) as *mut VipsImage;
            if p.is_null() {
                return Err(DoError::internal("output image is NULL"));
            }
            (self.g.g_object_ref)(p as *mut c_void);
            return Ok(Out::Image(Image { ptr: p, vips: self }));
        }
        if t == G_TYPE_INT {
            return Ok(Out::Int((self.g.g_value_get_int)(gv)));
        }
        if t == G_TYPE_UINT {
            return Ok(Out::Int((self.g.g_value_get_uint)(gv) as i32));
        }
        if t == G_TYPE_UINT64 {
            return Ok(Out::Uint64((self.g.g_value_get_uint64)(gv)));
        }
        if t == G_TYPE_DOUBLE {
            return Ok(Out::Double((self.g.g_value_get_double)(gv)));
        }
        if t == G_TYPE_BOOLEAN {
            return Ok(Out::Bool((self.g.g_value_get_boolean)(gv) != 0));
        }
        if t == G_TYPE_STRING {
            let p = (self.g.g_value_get_string)(gv);
            let s = if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            };
            return Ok(Out::Str(s));
        }
        if t == self.array_double_type {
            let area = (self.g.g_value_get_boxed)(gv) as *mut VipsArea;
            let mut n: c_int = 0;
            let p = (self.v.vips_array_double_get)(area, &mut n);
            let v = if p.is_null() {
                vec![]
            } else {
                std::slice::from_raw_parts(p, n as usize).to_vec()
            };
            return Ok(Out::ArrayDouble(v));
        }
        if t == self.array_int_type {
            let area = (self.g.g_value_get_boxed)(gv) as *mut VipsArea;
            let mut n: c_int = 0;
            let p = (self.v.vips_array_int_get)(area, &mut n);
            let v = if p.is_null() {
                vec![]
            } else {
                std::slice::from_raw_parts(p, n as usize).to_vec()
            };
            return Ok(Out::ArrayInt(v));
        }
        if t == self.blob_type {
            let area = (self.g.g_value_get_boxed)(gv) as *mut VipsArea;
            let mut len: size_t = 0;
            let p = (self.v.vips_blob_get)(area, &mut len);
            let v = if p.is_null() {
                vec![]
            } else {
                std::slice::from_raw_parts(p as *const u8, len).to_vec()
            };
            return Ok(Out::Blob(v));
        }
        let fundamental = (self.g.g_type_fundamental)(t);
        if fundamental == G_TYPE_ENUM || fundamental == G_TYPE_FLAGS {
            return Ok(Out::Int((self.g.g_value_get_enum)(gv)));
        }
        let name = CStr::from_ptr((self.g.g_type_name)(t))
            .to_string_lossy()
            .into_owned();
        Err(DoError::internal(format!(
            "unsupported output GType {name}"
        )))
    }
}

/// Input argument.
#[derive(Debug, Clone)]
pub enum Arg<'a> {
    /// gint.
    Int(i32),
    /// gdouble.
    Double(f64),
    /// gboolean.
    Bool(bool),
    /// gchararray.
    Str(String),
    /// VipsImage.
    Image(&'a Image),
    /// VipsArrayImage (unsupported; see error).
    Images(Vec<&'a Image>),
    /// VipsArrayDouble.
    ArrayDouble(Vec<f64>),
    /// VipsArrayInt.
    ArrayInt(Vec<i32>),
    /// VipsBlob (copied).
    Blob(Vec<u8>),
}

/// Output argument.
#[derive(Debug)]
pub enum Out {
    /// VipsImage.
    Image(Image),
    /// gint / enum / flags.
    Int(i32),
    /// guint64.
    Uint64(u64),
    /// gdouble.
    Double(f64),
    /// gboolean.
    Bool(bool),
    /// gchararray.
    Str(String),
    /// VipsArrayDouble.
    ArrayDouble(Vec<f64>),
    /// VipsArrayInt.
    ArrayInt(Vec<i32>),
    /// VipsBlob.
    Blob(Vec<u8>),
}

impl Out {
    /// Take the image.
    pub fn into_image(self) -> Option<Image> {
        match self {
            Out::Image(i) => Some(i),
            _ => None,
        }
    }
    /// Take the blob.
    pub fn into_blob(self) -> Option<Vec<u8>> {
        match self {
            Out::Blob(b) => Some(b),
            _ => None,
        }
    }
    /// Take a double.
    pub fn as_double(&self) -> Option<f64> {
        match self {
            Out::Double(d) => Some(*d),
            Out::Int(i) => Some(*i as f64),
            _ => None,
        }
    }
    /// Take an int.
    pub fn as_int(&self) -> Option<i32> {
        match self {
            Out::Int(i) => Some(*i),
            _ => None,
        }
    }
}

/// A libvips image (one GObject reference).
pub struct Image {
    ptr: *mut VipsImage,
    vips: &'static Vips,
}

// SAFETY: GObject refcounts are atomic and libvips images may be used from any thread once
// built. Not Sync: metadata setters mutate; callers keep one thread per image mutation.
unsafe impl Send for Image {}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: we own exactly one reference.
        unsafe { (self.vips.g.g_object_unref)(self.ptr as *mut c_void) }
    }
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "VipsImage({}x{}x{} {:?} {:?})",
            self.width(),
            self.height(),
            self.bands(),
            self.format(),
            self.interpretation()
        )
    }
}

impl Image {
    /// Width in pixels.
    pub fn width(&self) -> i32 {
        // SAFETY: valid image pointer.
        unsafe { (self.vips.v.vips_image_get_width)(self.ptr) }
    }
    /// Height in pixels (for multi-page images loaded with n>1 this is the toilet-roll height).
    pub fn height(&self) -> i32 {
        // SAFETY: valid image pointer.
        unsafe { (self.vips.v.vips_image_get_height)(self.ptr) }
    }
    /// Bands.
    pub fn bands(&self) -> i32 {
        // SAFETY: valid image pointer.
        unsafe { (self.vips.v.vips_image_get_bands)(self.ptr) }
    }
    /// Sample format.
    pub fn format(&self) -> BandFormat {
        // SAFETY: valid image pointer.
        BandFormat::from_i32(unsafe { (self.vips.v.vips_image_get_format)(self.ptr) })
            .unwrap_or(BandFormat::UChar)
    }
    /// Interpretation.
    pub fn interpretation(&self) -> Interpretation {
        // SAFETY: valid image pointer.
        Interpretation::from_i32(unsafe { (self.vips.v.vips_image_get_interpretation)(self.ptr) })
    }
    /// Horizontal resolution in pixels/mm.
    pub fn xres(&self) -> f64 {
        // SAFETY: valid image pointer.
        unsafe { (self.vips.v.vips_image_get_xres)(self.ptr) }
    }
    /// Vertical resolution in pixels/mm.
    pub fn yres(&self) -> f64 {
        // SAFETY: valid image pointer.
        unsafe { (self.vips.v.vips_image_get_yres)(self.ptr) }
    }
    /// libvips' alpha heuristic (bands 2 or 4 for non-CMYK, etc.).
    pub fn has_alpha(&self) -> bool {
        // SAFETY: valid image pointer.
        unsafe { (self.vips.v.vips_image_hasalpha)(self.ptr) != 0 }
    }
    /// `n-pages` metadata or 1.
    pub fn n_pages(&self) -> i32 {
        // SAFETY: valid image pointer.
        unsafe { (self.vips.v.vips_image_get_n_pages)(self.ptr) }
    }
    /// `page-height` metadata or image height.
    pub fn page_height(&self) -> i32 {
        // SAFETY: valid image pointer.
        unsafe { (self.vips.v.vips_image_get_page_height)(self.ptr) }
    }

    /// True if metadata field exists.
    pub fn has(&self, name: &str) -> bool {
        let Ok(c) = cstr(name) else { return false };
        // SAFETY: valid image and C string.
        unsafe { (self.vips.v.vips_image_get_typeof)(self.ptr, c.as_ptr()) != 0 }
    }
    /// Metadata field names.
    pub fn fields(&self) -> Vec<String> {
        // SAFETY: returns a NULL-terminated array of C strings we must free with g_strfreev.
        unsafe {
            let arr = (self.vips.v.vips_image_get_fields)(self.ptr);
            if arr.is_null() {
                return vec![];
            }
            let mut out = Vec::new();
            let mut i = 0;
            loop {
                let p = *arr.add(i);
                if p.is_null() {
                    break;
                }
                out.push(CStr::from_ptr(p).to_string_lossy().into_owned());
                i += 1;
            }
            (self.vips.gl.g_strfreev)(arr);
            out
        }
    }
    /// Integer metadata.
    pub fn get_int(&self, name: &str) -> Option<i32> {
        let c = cstr(name).ok()?;
        let mut v: c_int = 0;
        // SAFETY: valid image and C string; out pointer valid.
        unsafe {
            if (self.vips.v.vips_image_get_int)(self.ptr, c.as_ptr(), &mut v) == 0 {
                Some(v)
            } else {
                (self.vips.v.vips_error_clear)();
                None
            }
        }
    }
    /// Double metadata.
    pub fn get_double(&self, name: &str) -> Option<f64> {
        let c = cstr(name).ok()?;
        let mut v: f64 = 0.0;
        // SAFETY: as above.
        unsafe {
            if (self.vips.v.vips_image_get_double)(self.ptr, c.as_ptr(), &mut v) == 0 {
                Some(v)
            } else {
                (self.vips.v.vips_error_clear)();
                None
            }
        }
    }
    /// String metadata (copied).
    pub fn get_string(&self, name: &str) -> Option<String> {
        let c = cstr(name).ok()?;
        let mut p: *const c_char = ptr::null();
        // SAFETY: libvips returns a pointer owned by the image, valid while the image lives.
        unsafe {
            if (self.vips.v.vips_image_get_string)(self.ptr, c.as_ptr(), &mut p) == 0
                && !p.is_null()
            {
                Some(CStr::from_ptr(p).to_string_lossy().into_owned())
            } else {
                (self.vips.v.vips_error_clear)();
                None
            }
        }
    }
    /// Blob metadata (copied), e.g. "icc-profile-data", "exif-data", "xmp-data", "iptc-data".
    pub fn get_blob(&self, name: &str) -> Option<Vec<u8>> {
        let c = cstr(name).ok()?;
        let mut p: *const c_void = ptr::null();
        let mut len: size_t = 0;
        // SAFETY: as above; we copy before returning.
        unsafe {
            if (self.vips.v.vips_image_get_blob)(self.ptr, c.as_ptr(), &mut p, &mut len) == 0
                && !p.is_null()
            {
                Some(std::slice::from_raw_parts(p as *const u8, len).to_vec())
            } else {
                (self.vips.v.vips_error_clear)();
                None
            }
        }
    }
    /// Int array metadata (e.g. "delay").
    pub fn get_array_int(&self, name: &str) -> Option<Vec<i32>> {
        let c = cstr(name).ok()?;
        let mut p: *mut c_int = ptr::null_mut();
        let mut n: c_int = 0;
        // SAFETY: as above.
        unsafe {
            if (self.vips.v.vips_image_get_array_int)(self.ptr, c.as_ptr(), &mut p, &mut n) == 0
                && !p.is_null()
            {
                Some(std::slice::from_raw_parts(p, n as usize).to_vec())
            } else {
                (self.vips.v.vips_error_clear)();
                None
            }
        }
    }
    /// Double array metadata (e.g. "background").
    pub fn get_array_double(&self, name: &str) -> Option<Vec<f64>> {
        let c = cstr(name).ok()?;
        let mut p: *mut f64 = ptr::null_mut();
        let mut n: c_int = 0;
        // SAFETY: as above.
        unsafe {
            if (self.vips.v.vips_image_get_array_double)(self.ptr, c.as_ptr(), &mut p, &mut n) == 0
                && !p.is_null()
            {
                Some(std::slice::from_raw_parts(p, n as usize).to_vec())
            } else {
                (self.vips.v.vips_error_clear)();
                None
            }
        }
    }
    /// Set integer metadata.
    pub fn set_int(&mut self, name: &str, v: i32) -> DoResult<()> {
        let c = cstr(name)?;
        // SAFETY: valid image; setter copies the name.
        unsafe { (self.vips.v.vips_image_set_int)(self.ptr, c.as_ptr(), v) };
        Ok(())
    }
    /// Set double metadata.
    pub fn set_double(&mut self, name: &str, v: f64) -> DoResult<()> {
        let c = cstr(name)?;
        // SAFETY: as above.
        unsafe { (self.vips.v.vips_image_set_double)(self.ptr, c.as_ptr(), v) };
        Ok(())
    }
    /// Set string metadata.
    pub fn set_string(&mut self, name: &str, v: &str) -> DoResult<()> {
        let c = cstr(name)?;
        let cv = cstr(v)?;
        // SAFETY: as above; libvips copies the string.
        unsafe { (self.vips.v.vips_image_set_string)(self.ptr, c.as_ptr(), cv.as_ptr()) };
        Ok(())
    }
    /// Set blob metadata (copied).
    pub fn set_blob(&mut self, name: &str, data: &[u8]) -> DoResult<()> {
        let c = cstr(name)?;
        // SAFETY: vips_image_set_blob_copy copies the data.
        unsafe {
            (self.vips.v.vips_image_set_blob_copy)(
                self.ptr,
                c.as_ptr(),
                data.as_ptr() as *const c_void,
                data.len(),
            )
        };
        Ok(())
    }
    /// Set int array metadata.
    pub fn set_array_int(&mut self, name: &str, v: &[i32]) -> DoResult<()> {
        let c = cstr(name)?;
        // SAFETY: libvips copies the array.
        unsafe {
            (self.vips.v.vips_image_set_array_int)(
                self.ptr,
                c.as_ptr(),
                v.as_ptr(),
                v.len() as c_int,
            )
        };
        Ok(())
    }
    /// Set double array metadata.
    pub fn set_array_double(&mut self, name: &str, v: &[f64]) -> DoResult<()> {
        let c = cstr(name)?;
        // SAFETY: libvips copies the array.
        unsafe {
            (self.vips.v.vips_image_set_array_double)(
                self.ptr,
                c.as_ptr(),
                v.as_ptr(),
                v.len() as c_int,
            )
        };
        Ok(())
    }
    /// Remove metadata; returns true if it existed.
    pub fn remove(&mut self, name: &str) -> bool {
        let Ok(c) = cstr(name) else { return false };
        // SAFETY: valid image and C string.
        unsafe { (self.vips.v.vips_image_remove)(self.ptr, c.as_ptr()) != 0 }
    }

    /// Run a one-image-in, one-image-out operation (`self` bound to the "in" argument).
    ///
    /// Not every libvips operation calls its image argument `in`: `extract_area`/`crop`
    /// and `smartcrop`, for instance, call it `input`, and passing the wrong name fails
    /// with "parameter input not set". Use [`Image::op_as`] for those.
    pub fn op(&self, name: &str, extra: &[(&str, Arg)], options: &str) -> DoResult<Image> {
        self.op_as("in", name, extra, options)
    }

    /// [`Image::op`] with an explicit name for the input-image argument.
    pub fn op_as(
        &self,
        input_arg: &str,
        name: &str,
        extra: &[(&str, Arg)],
        options: &str,
    ) -> DoResult<Image> {
        let mut inputs: Vec<(&str, Arg)> = Vec::with_capacity(extra.len() + 1);
        inputs.push((input_arg, Arg::Image(self)));
        inputs.extend(extra.iter().cloned());
        let outs = self.vips.call(name, &inputs, options, &["out"])?;
        outs.into_iter()
            .next()
            .and_then(Out::into_image)
            .ok_or_else(|| DoError::internal(format!("{name} produced no image")))
    }

    /// Make a private copy so metadata edits do not affect shared pipeline nodes.
    pub fn copy(&self) -> DoResult<Image> {
        self.op("copy", &[], "")
    }

    /// Render to a memory buffer of interleaved samples (evaluates the pipeline).
    pub fn to_memory(&self) -> DoResult<Vec<u8>> {
        let mut len: size_t = 0;
        // SAFETY: returns a g_malloc'd buffer we copy and free.
        unsafe {
            let p = (self.vips.v.vips_image_write_to_memory)(self.ptr, &mut len);
            if p.is_null() {
                return Err(self
                    .vips
                    .take_error(ErrorCode::Internal, "vips_image_write_to_memory"));
            }
            let v = std::slice::from_raw_parts(p as *const u8, len).to_vec();
            (self.vips.gl.g_free)(p);
            Ok(v)
        }
    }

    /// Encode to a buffer with a saver chosen by `suffix` (e.g. ".png") and an option string
    /// (e.g. "compression=9,interlace=true"). Options are validated by libvips.
    pub fn to_buffer(&self, suffix: &str, options: &str) -> DoResult<Vec<u8>> {
        let saver = self.vips.find_saver_buffer(suffix).ok_or_else(|| {
            DoError::new(
                ErrorCode::UnsupportedByEngine,
                format!("libvips cannot save {suffix} to a buffer"),
            )
        })?;
        let outs = self
            .vips
            .call(&saver, &[("in", Arg::Image(self))], options, &["buffer"])?;
        outs.into_iter()
            .next()
            .and_then(Out::into_blob)
            .ok_or_else(|| DoError::internal("saver produced no buffer"))
    }

    /// Encode straight to a file (saver chosen by the path suffix).
    pub fn to_file(&self, path: &Path, options: &str) -> DoResult<()> {
        let suffix = path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let saver = self.vips.find_saver(&suffix).ok_or_else(|| {
            DoError::new(
                ErrorCode::UnsupportedByEngine,
                format!("libvips cannot save {suffix} files"),
            )
        })?;
        self.vips.call(
            &saver,
            &[
                ("in", Arg::Image(self)),
                ("filename", Arg::Str(path.to_string_lossy().into_owned())),
            ],
            options,
            &[],
        )?;
        Ok(())
    }
}

impl Vips {
    fn find_saver_buffer(&self, suffix: &str) -> Option<String> {
        let c = cstr(suffix).ok()?;
        // SAFETY: valid C string.
        unsafe {
            let p = (self.v.vips_foreign_find_save_buffer)(c.as_ptr());
            (self.v.vips_error_clear)();
            if p.is_null() {
                None
            } else {
                Some(CStr::from_ptr(p).to_string_lossy().into_owned())
            }
        }
    }
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("").trim()
}

/// Map libvips error text to a more specific code where the message is unambiguous.
fn classify(default: ErrorCode, msg: &str) -> ErrorCode {
    let m = msg.to_ascii_lowercase();
    if m.contains("is not a known file format") || m.contains("not a known file format") {
        ErrorCode::UnrecognizedInput
    } else if m.contains("unable to open") || m.contains("no such file") {
        ErrorCode::Io
    } else if m.contains("truncated")
        || m.contains("premature end")
        || m.contains("bad ")
        || m.contains("corrupt")
    {
        ErrorCode::MalformedInput
    } else if m.contains("too large") || m.contains("exceeds") || m.contains("limit") {
        ErrorCode::LimitExceeded
    } else if m.contains("unsupported") || m.contains("not supported") {
        ErrorCode::UnsupportedByEngine
    } else {
        default
    }
}

/// Add `bin_dir` to the process's DLL search path and harden the search order.
///
/// This is the same call [`Vips::load`] makes, exposed on its own so that a crate which
/// links an *import library* — rather than loading through this adapter — can make the
/// bundle directory findable before the first call into that library. On Windows it also
/// removes the current directory and `PATH` from the search order, which is the documented
/// mitigation against DLL planting. A no-op on other platforms.
pub fn register_native_dll_directory(bin_dir: &Path) {
    register_dll_directory(bin_dir);
}

/// Load one shared library from the bundle **by absolute path** and leak the handle so it
/// stays resident for the process lifetime.
///
/// Used to satisfy delay-loaded imports: once a module with this file name is resident, the
/// delay-load helper's `LoadLibrary("<name>")` resolves to it without consulting `PATH`.
/// Returns the error text from the loader on failure, so callers can report the real reason
/// (a missing file, a missing transitive dependency, an architecture mismatch) instead of a
/// bare "DLL not found".
pub fn preload_native_library(bin_dir: &Path, file_name: &str) -> Result<(), String> {
    let path = bin_dir.join(file_name);
    if !path.is_file() {
        return Err(format!("{} is not present", path.display()));
    }
    // SAFETY: loading a library runs its `DllMain`; these are the app's own bundled
    // libraries, loaded from an absolute path with a restricted search order, exactly as
    // `Vips::load` does. The handle is deliberately leaked: unloading a library that other
    // code has already resolved imports against would be unsound.
    let lib = unsafe { open_library(&path) }.map_err(|e| format!("{}: {e}", path.display()))?;
    std::mem::forget(lib);
    Ok(())
}

/// Locate the native bin directory from `DO_NATIVE_DIR` (set in `.cargo/config.toml`) or an
/// explicit override, for tests and the worker.
pub fn default_native_bin_dir() -> Option<PathBuf> {
    let root = std::env::var_os("DO_NATIVE_DIR")?;
    let triple_dir = if cfg!(target_os = "windows") {
        "win-x64"
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "mac-arm64"
        } else {
            "mac-x64"
        }
    } else {
        "linux-x64"
    };
    let p = PathBuf::from(root).join(triple_dir).join("bin");
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vips() -> &'static Vips {
        let dir = default_native_bin_dir().expect("DO_NATIVE_DIR set by .cargo/config.toml");
        Vips::load(&dir).expect("libvips loads from the native bundle")
    }

    #[test]
    fn loads_and_reports_version() {
        let v = vips();
        assert_eq!(
            v.version(),
            (8, 18, 6),
            "bundle version pinned in native-manifest.json"
        );
        assert_eq!(v.version_string(), "8.18.6");
        assert!(v.has_operation("jpegsave"));
        assert!(v.has_operation("heifsave"));
        assert!(!v.has_operation("definitely_not_an_op"));
    }

    #[test]
    fn black_png_roundtrip_and_metadata() {
        let v = vips();
        let outs = v
            .call(
                "black",
                &[("width", Arg::Int(7)), ("height", Arg::Int(5))],
                "bands=3",
                &["out"],
            )
            .unwrap();
        let img = outs.into_iter().next().unwrap().into_image().unwrap();
        assert_eq!((img.width(), img.height(), img.bands()), (7, 5, 3));
        let mut img = img.copy().unwrap();
        img.set_int("orientation", 6).unwrap();
        img.set_string("do-test", "hello").unwrap();
        img.set_blob("icc-profile-data", b"not-a-real-profile")
            .unwrap();
        assert_eq!(img.get_int("orientation"), Some(6));
        assert_eq!(img.get_string("do-test").as_deref(), Some("hello"));
        assert_eq!(
            img.get_blob("icc-profile-data").unwrap(),
            b"not-a-real-profile"
        );
        assert!(img.remove("do-test"));
        assert!(!img.has("do-test"));

        let png = img.to_buffer(".png", "compression=1").unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let back = v.image_from_buffer(&png, "").unwrap();
        assert_eq!((back.width(), back.height(), back.bands()), (7, 5, 3));
        assert_eq!(back.format(), BandFormat::UChar);
        let raw = back.to_memory().unwrap();
        assert_eq!(raw.len(), 7 * 5 * 3);
        assert!(raw.iter().all(|&b| b == 0));
    }

    #[test]
    fn resize_with_kernel_option_and_invalid_option() {
        let v = vips();
        let outs = v
            .call(
                "black",
                &[("width", Arg::Int(100)), ("height", Arg::Int(50))],
                "bands=1",
                &["out"],
            )
            .unwrap();
        let img = outs.into_iter().next().unwrap().into_image().unwrap();
        let half = img
            .op("resize", &[("scale", Arg::Double(0.5))], "kernel=lanczos3")
            .unwrap();
        assert_eq!((half.width(), half.height()), (50, 25));
        let err = img
            .op("resize", &[("scale", Arg::Double(0.5))], "kernel=nonsense")
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ParameterOutOfRange, "{err:?}");
        let err = img.op("no_such_operation", &[], "").unwrap_err();
        assert_eq!(err.code, ErrorCode::UnsupportedByEngine);
    }

    #[test]
    fn from_memory_and_stats() {
        let v = vips();
        let data: Vec<u8> = (0..16u8).collect();
        let img = v
            .image_from_memory(&data, 4, 4, 1, BandFormat::UChar)
            .unwrap();
        let outs = v
            .call("max", &[("in", Arg::Image(&img))], "", &["out"])
            .unwrap();
        assert_eq!(outs[0].as_double(), Some(15.0));
        let outs = v
            .call("avg", &[("in", Arg::Image(&img))], "", &["out"])
            .unwrap();
        assert_eq!(outs[0].as_double(), Some(7.5));
        let u16s: Vec<u8> = [0u16, 65535, 1000, 2000]
            .iter()
            .flat_map(|x| x.to_ne_bytes())
            .collect();
        let img16 = v
            .image_from_memory(&u16s, 2, 2, 1, BandFormat::UShort)
            .unwrap();
        assert_eq!(img16.format(), BandFormat::UShort);
        let outs = v
            .call("max", &[("in", Arg::Image(&img16))], "", &["out"])
            .unwrap();
        assert_eq!(outs[0].as_double(), Some(65535.0));
    }

    #[test]
    fn missing_file_is_io_or_unrecognized() {
        let v = vips();
        let err = v
            .image_from_file(Path::new("Z:/definitely/missing.png"), "")
            .unwrap_err();
        assert!(
            matches!(err.code, ErrorCode::Io | ErrorCode::UnrecognizedInput),
            "{err:?}"
        );
    }

    #[test]
    fn saver_discovery_reflects_bundle() {
        let v = vips();
        assert!(v.find_saver(".jxl").is_some());
        assert!(v.find_saver(".avif").is_some());
        assert!(v.find_saver(".tif").is_some());
        assert!(v.find_saver(".xyzzy").is_none());
    }
}
