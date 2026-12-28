//! Raw symbol table for libvips / GObject / GLib, resolved at runtime with `libloading`.
//!
//! Only C-ABI functions with fixed signatures are used. The GObject generic property API
//! replaces libvips' C varargs convenience wrappers, so no variadic calls are needed.
//! Struct layouts referenced here (`GValue`) are part of the stable GLib ABI.

#![allow(non_camel_case_types, dead_code, missing_docs)]

use libc::{c_char, c_double, c_int, c_uint, c_void, size_t};

/// `GType` is `gsize`.
pub type GType = usize;
pub type gboolean = c_int;
pub type gpointer = *mut c_void;

/// Opaque GObject.
#[repr(C)]
pub struct GObject {
    _private: [u8; 0],
}
/// Opaque VipsImage (a GObject).
#[repr(C)]
pub struct VipsImage {
    _private: [u8; 0],
}
/// Opaque VipsOperation (a GObject).
#[repr(C)]
pub struct VipsOperation {
    _private: [u8; 0],
}
/// Opaque VipsArea-derived boxed types.
#[repr(C)]
pub struct VipsArea {
    _private: [u8; 0],
}

/// GValue: `GType g_type; union { gint, guint, glong, gulong, gint64, guint64, gfloat, gdouble, gpointer } data[2];`
/// 24 bytes on 64-bit targets. Must be zero-initialised before `g_value_init`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GValue {
    pub g_type: GType,
    pub data: [u64; 2],
}

impl GValue {
    pub const ZERO: GValue = GValue {
        g_type: 0,
        data: [0, 0],
    };
}

// Fundamental GLib type ids: G_TYPE_MAKE_FUNDAMENTAL(x) = x << 2 (stable ABI).
pub const G_TYPE_INVALID: GType = 0;
pub const G_TYPE_INT: GType = 6 << 2;
pub const G_TYPE_UINT: GType = 7 << 2;
pub const G_TYPE_UINT64: GType = 11 << 2;
pub const G_TYPE_DOUBLE: GType = 15 << 2;
pub const G_TYPE_BOOLEAN: GType = 5 << 2;
pub const G_TYPE_STRING: GType = 16 << 2;

/// VipsBandFormat.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandFormat {
    UChar = 0,
    Char = 1,
    UShort = 2,
    Short = 3,
    UInt = 4,
    Int = 5,
    Float = 6,
    Complex = 7,
    Double = 8,
    DpComplex = 9,
}

impl BandFormat {
    pub fn from_i32(v: i32) -> Option<Self> {
        Some(match v {
            0 => BandFormat::UChar,
            1 => BandFormat::Char,
            2 => BandFormat::UShort,
            3 => BandFormat::Short,
            4 => BandFormat::UInt,
            5 => BandFormat::Int,
            6 => BandFormat::Float,
            7 => BandFormat::Complex,
            8 => BandFormat::Double,
            9 => BandFormat::DpComplex,
            _ => return None,
        })
    }
    /// Bytes per sample.
    pub fn size(self) -> usize {
        match self {
            BandFormat::UChar | BandFormat::Char => 1,
            BandFormat::UShort | BandFormat::Short => 2,
            BandFormat::UInt | BandFormat::Int | BandFormat::Float => 4,
            BandFormat::Complex | BandFormat::Double => 8,
            BandFormat::DpComplex => 16,
        }
    }
    /// libvips nickname (for option strings).
    pub fn nick(self) -> &'static str {
        match self {
            BandFormat::UChar => "uchar",
            BandFormat::Char => "char",
            BandFormat::UShort => "ushort",
            BandFormat::Short => "short",
            BandFormat::UInt => "uint",
            BandFormat::Int => "int",
            BandFormat::Float => "float",
            BandFormat::Complex => "complex",
            BandFormat::Double => "double",
            BandFormat::DpComplex => "dpcomplex",
        }
    }
}

/// VipsInterpretation (subset that matters; others map to `Other`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpretation {
    Multiband,
    BW,
    Histogram,
    Xyz,
    Lab,
    Cmyk,
    Labq,
    Rgb,
    Cmc,
    Lch,
    Labs,
    Srgb,
    Yxy,
    Fourier,
    Rgb16,
    Grey16,
    Matrix,
    ScRgb,
    Hsv,
    Other(i32),
}

impl Interpretation {
    pub fn from_i32(v: i32) -> Self {
        match v {
            0 => Interpretation::Multiband,
            1 => Interpretation::BW,
            10 => Interpretation::Histogram,
            12 => Interpretation::Xyz,
            13 => Interpretation::Lab,
            15 => Interpretation::Cmyk,
            16 => Interpretation::Labq,
            17 => Interpretation::Rgb,
            18 => Interpretation::Cmc,
            19 => Interpretation::Lch,
            21 => Interpretation::Labs,
            22 => Interpretation::Srgb,
            23 => Interpretation::Yxy,
            24 => Interpretation::Fourier,
            25 => Interpretation::Rgb16,
            26 => Interpretation::Grey16,
            27 => Interpretation::Matrix,
            28 => Interpretation::ScRgb,
            29 => Interpretation::Hsv,
            o => Interpretation::Other(o),
        }
    }
    pub fn nick(self) -> &'static str {
        match self {
            Interpretation::Multiband => "multiband",
            Interpretation::BW => "b-w",
            Interpretation::Histogram => "histogram",
            Interpretation::Xyz => "xyz",
            Interpretation::Lab => "lab",
            Interpretation::Cmyk => "cmyk",
            Interpretation::Labq => "labq",
            Interpretation::Rgb => "rgb",
            Interpretation::Cmc => "cmc",
            Interpretation::Lch => "lch",
            Interpretation::Labs => "labs",
            Interpretation::Srgb => "srgb",
            Interpretation::Yxy => "yxy",
            Interpretation::Fourier => "fourier",
            Interpretation::Rgb16 => "rgb16",
            Interpretation::Grey16 => "grey16",
            Interpretation::Matrix => "matrix",
            Interpretation::ScRgb => "scrgb",
            Interpretation::Hsv => "hsv",
            Interpretation::Other(_) => "multiband",
        }
    }
}

/// Callback type for `vips_image_set_blob` free function.
pub type VipsCallbackFn = Option<unsafe extern "C" fn(a: gpointer, b: gpointer) -> c_int>;

macro_rules! symbols {
    ($vis:vis struct $name:ident { $( $field:ident : unsafe extern "C" fn($($arg:ty),*) $(-> $ret:ty)? ; )* }) => {
        $vis struct $name {
            $( pub $field: unsafe extern "C" fn($($arg),*) $(-> $ret)?, )*
        }
        impl $name {
            /// Resolve every symbol from `lib`; fails naming the first missing symbol.
            ///
            /// # Safety
            /// `lib` must be the pinned libvips/GLib build whose exported C signatures match the
            /// declarations in this table; a mismatch is undefined behaviour at call time.
            pub unsafe fn load(lib: &libloading::Library) -> Result<Self, String> {
                Ok(Self {
                    $( $field: *lib.get(concat!(stringify!($field), "\0").as_bytes())
                        .map_err(|e| format!("missing symbol {}: {e}", stringify!($field)))?, )*
                })
            }
        }
    };
}

symbols! {
    pub struct VipsFns {
        vips_init: unsafe extern "C" fn(*const c_char) -> c_int;
        vips_shutdown: unsafe extern "C" fn();
        vips_version: unsafe extern "C" fn(c_int) -> c_int;
        vips_error_buffer: unsafe extern "C" fn() -> *const c_char;
        vips_error_clear: unsafe extern "C" fn();
        vips_leak_set: unsafe extern "C" fn(gboolean);
        vips_concurrency_set: unsafe extern "C" fn(c_int);
        vips_concurrency_get: unsafe extern "C" fn() -> c_int;
        vips_cache_set_max: unsafe extern "C" fn(c_int);
        vips_cache_set_max_mem: unsafe extern "C" fn(size_t);
        vips_cache_set_max_files: unsafe extern "C" fn(c_int);
        vips_image_get_type: unsafe extern "C" fn() -> GType;
        vips_array_double_get_type: unsafe extern "C" fn() -> GType;
        vips_array_int_get_type: unsafe extern "C" fn() -> GType;
        vips_blob_get_type: unsafe extern "C" fn() -> GType;
        vips_array_double_new: unsafe extern "C" fn(*const c_double, c_int) -> *mut VipsArea;
        vips_array_int_new: unsafe extern "C" fn(*const c_int, c_int) -> *mut VipsArea;
        vips_array_double_get: unsafe extern "C" fn(*mut VipsArea, *mut c_int) -> *mut c_double;
        vips_array_int_get: unsafe extern "C" fn(*mut VipsArea, *mut c_int) -> *mut c_int;
        vips_blob_copy: unsafe extern "C" fn(*const c_void, size_t) -> *mut VipsArea;
        vips_blob_get: unsafe extern "C" fn(*mut VipsArea, *mut size_t) -> *const c_void;
        vips_area_unref: unsafe extern "C" fn(*mut VipsArea);
        vips_image_new_from_memory_copy: unsafe extern "C" fn(*const c_void, size_t, c_int, c_int, c_int, c_int) -> *mut VipsImage;
        vips_image_write_to_memory: unsafe extern "C" fn(*mut VipsImage, *mut size_t) -> *mut c_void;
        vips_image_copy_memory: unsafe extern "C" fn(*mut VipsImage) -> *mut VipsImage;
        vips_image_get_width: unsafe extern "C" fn(*const VipsImage) -> c_int;
        vips_image_get_height: unsafe extern "C" fn(*const VipsImage) -> c_int;
        vips_image_get_bands: unsafe extern "C" fn(*const VipsImage) -> c_int;
        vips_image_get_format: unsafe extern "C" fn(*const VipsImage) -> c_int;
        vips_image_get_interpretation: unsafe extern "C" fn(*const VipsImage) -> c_int;
        vips_image_get_xres: unsafe extern "C" fn(*const VipsImage) -> c_double;
        vips_image_get_yres: unsafe extern "C" fn(*const VipsImage) -> c_double;
        vips_image_hasalpha: unsafe extern "C" fn(*mut VipsImage) -> c_int;
        vips_image_get_n_pages: unsafe extern "C" fn(*mut VipsImage) -> c_int;
        vips_image_get_page_height: unsafe extern "C" fn(*mut VipsImage) -> c_int;
        vips_image_get_typeof: unsafe extern "C" fn(*const VipsImage, *const c_char) -> GType;
        vips_image_get_int: unsafe extern "C" fn(*const VipsImage, *const c_char, *mut c_int) -> c_int;
        vips_image_get_double: unsafe extern "C" fn(*const VipsImage, *const c_char, *mut c_double) -> c_int;
        vips_image_get_string: unsafe extern "C" fn(*const VipsImage, *const c_char, *mut *const c_char) -> c_int;
        vips_image_get_blob: unsafe extern "C" fn(*const VipsImage, *const c_char, *mut *const c_void, *mut size_t) -> c_int;
        vips_image_get_array_int: unsafe extern "C" fn(*mut VipsImage, *const c_char, *mut *mut c_int, *mut c_int) -> c_int;
        vips_image_get_array_double: unsafe extern "C" fn(*mut VipsImage, *const c_char, *mut *mut c_double, *mut c_int) -> c_int;
        vips_image_set_int: unsafe extern "C" fn(*mut VipsImage, *const c_char, c_int);
        vips_image_set_double: unsafe extern "C" fn(*mut VipsImage, *const c_char, c_double);
        vips_image_set_string: unsafe extern "C" fn(*mut VipsImage, *const c_char, *const c_char);
        vips_image_set_blob_copy: unsafe extern "C" fn(*mut VipsImage, *const c_char, *const c_void, size_t);
        vips_image_set_array_int: unsafe extern "C" fn(*mut VipsImage, *const c_char, *const c_int, c_int);
        vips_image_set_array_double: unsafe extern "C" fn(*mut VipsImage, *const c_char, *const c_double, c_int);
        vips_image_remove: unsafe extern "C" fn(*mut VipsImage, *const c_char) -> gboolean;
        vips_image_get_fields: unsafe extern "C" fn(*mut VipsImage) -> *mut *mut c_char;
        vips_operation_new: unsafe extern "C" fn(*const c_char) -> *mut VipsOperation;
        vips_cache_operation_build: unsafe extern "C" fn(*mut VipsOperation) -> *mut VipsOperation;
        vips_object_unref_outputs: unsafe extern "C" fn(*mut c_void);
        vips_object_set_from_string: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
        vips_type_find: unsafe extern "C" fn(*const c_char, *const c_char) -> GType;
        vips_nickname_find: unsafe extern "C" fn(GType) -> *const c_char;
        vips_foreign_find_load: unsafe extern "C" fn(*const c_char) -> *const c_char;
        vips_foreign_find_load_buffer: unsafe extern "C" fn(*const c_void, size_t) -> *const c_char;
        vips_foreign_find_save: unsafe extern "C" fn(*const c_char) -> *const c_char;
        vips_foreign_find_save_buffer: unsafe extern "C" fn(*const c_char) -> *const c_char;
        vips_enum_from_nick: unsafe extern "C" fn(*const c_char, GType, *const c_char) -> c_int;
    }
}

symbols! {
    pub struct GObjectFns {
        g_object_ref: unsafe extern "C" fn(gpointer) -> gpointer;
        g_object_unref: unsafe extern "C" fn(gpointer);
        g_object_set_property: unsafe extern "C" fn(*mut GObject, *const c_char, *const GValue);
        g_object_get_property: unsafe extern "C" fn(*mut GObject, *const c_char, *mut GValue);
        g_value_init: unsafe extern "C" fn(*mut GValue, GType) -> *mut GValue;
        g_value_unset: unsafe extern "C" fn(*mut GValue);
        g_value_set_int: unsafe extern "C" fn(*mut GValue, c_int);
        g_value_set_uint: unsafe extern "C" fn(*mut GValue, c_uint);
        g_value_set_uint64: unsafe extern "C" fn(*mut GValue, u64);
        g_value_set_double: unsafe extern "C" fn(*mut GValue, c_double);
        g_value_set_boolean: unsafe extern "C" fn(*mut GValue, gboolean);
        g_value_set_string: unsafe extern "C" fn(*mut GValue, *const c_char);
        g_value_set_object: unsafe extern "C" fn(*mut GValue, gpointer);
        g_value_set_boxed: unsafe extern "C" fn(*mut GValue, *const c_void);
        g_value_set_enum: unsafe extern "C" fn(*mut GValue, c_int);
        g_value_get_int: unsafe extern "C" fn(*const GValue) -> c_int;
        g_value_get_uint: unsafe extern "C" fn(*const GValue) -> c_uint;
        g_value_get_uint64: unsafe extern "C" fn(*const GValue) -> u64;
        g_value_get_double: unsafe extern "C" fn(*const GValue) -> c_double;
        g_value_get_boolean: unsafe extern "C" fn(*const GValue) -> gboolean;
        g_value_get_string: unsafe extern "C" fn(*const GValue) -> *const c_char;
        g_value_get_object: unsafe extern "C" fn(*const GValue) -> gpointer;
        g_value_get_boxed: unsafe extern "C" fn(*const GValue) -> gpointer;
        g_value_get_enum: unsafe extern "C" fn(*const GValue) -> c_int;
        g_type_check_value_holds: unsafe extern "C" fn(*const GValue, GType) -> gboolean;
        g_type_name: unsafe extern "C" fn(GType) -> *const c_char;
        g_type_fundamental: unsafe extern "C" fn(GType) -> GType;
        g_type_is_a: unsafe extern "C" fn(GType, GType) -> gboolean;
    }
}

symbols! {
    pub struct GLibFns {
        g_free: unsafe extern "C" fn(gpointer);
        g_strfreev: unsafe extern "C" fn(*mut *mut c_char);
    }
}

/// G_TYPE_ENUM fundamental id (12 << 2), G_TYPE_FLAGS (13 << 2), G_TYPE_BOXED (18 << 2), G_TYPE_OBJECT (20 << 2).
pub const G_TYPE_ENUM: GType = 12 << 2;
pub const G_TYPE_FLAGS: GType = 13 << 2;
pub const G_TYPE_BOXED: GType = 18 << 2;
pub const G_TYPE_OBJECT: GType = 20 << 2;
