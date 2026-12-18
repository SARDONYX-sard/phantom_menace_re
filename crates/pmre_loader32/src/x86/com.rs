//! Minimal COM object support for the DirectX HLE.
//!
//! Every interface pointer handed to the game points at an [`Iface`]: the
//! vtable pointer first, as COM requires, then a reference count and the
//! Rust state. Methods are `extern "system"` functions that take the
//! interface pointer as their first argument.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};

use super::log::log;

pub const S_OK: i32 = 0;
pub const E_NOTIMPL: i32 = 0x8000_4001_u32 as i32;
pub const E_NOINTERFACE: i32 = 0x8000_4002_u32 as i32;
pub const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;

/// A vtable: function addresses in method order.
pub type Vtable = LazyLock<Vec<usize>>;

/// One COM interface instance.
#[repr(C)]
pub struct Iface<T> {
    vtbl: *const usize,
    refs: AtomicU32,
    pub inner: T,
}

// SAFETY: the vtable pointer refers to a static table; T carries its own
// synchronization.
unsafe impl<T: Sync> Sync for Iface<T> {}
// SAFETY: as above.
unsafe impl<T: Send> Send for Iface<T> {}

impl<T> Iface<T> {
    /// Allocates an interface with one reference and returns its pointer.
    /// The allocation lives until the last `Release`.
    pub fn create(vtbl: &'static Vtable, inner: T) -> *mut Iface<T> {
        Box::into_raw(Box::new(Iface {
            vtbl: vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            inner,
        }))
    }

    pub fn add_ref(&self) -> u32 {
        self.refs.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }

    /// Drops one reference and frees the object when none remain.
    ///
    /// # Safety
    /// `this` must come from [`Iface::create`] and hold a reference.
    pub unsafe fn release(this: *mut Iface<T>) -> u32 {
        // SAFETY: the caller guarantees the pointer is live.
        let left = unsafe { &*this }
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            .wrapping_sub(1);
        if left == 0 {
            // SAFETY: the last reference is gone; the box came from create.
            drop(unsafe { Box::from_raw(this) });
        }
        left
    }

    /// Returns the object if `ptr` is one of ours with the given vtable.
    ///
    /// # Safety
    /// `ptr` must be null or a valid COM interface pointer.
    pub unsafe fn from_ptr<'a>(
        ptr: *const core::ffi::c_void,
        vtbl: &'static Vtable,
    ) -> Option<&'a Iface<T>> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: a COM pointer points at its vtable pointer.
        let found = unsafe { *ptr.cast::<*const usize>() };
        if found != vtbl.as_ptr() {
            return None;
        }
        // SAFETY: the vtable identifies the object as an Iface<T>.
        Some(unsafe { &*ptr.cast::<Iface<T>>() })
    }
}

/// An owned reference to one of our interfaces, released on drop.
pub struct ComRef<T>(std::ptr::NonNull<Iface<T>>);

// SAFETY: Iface<T> is Sync/Send when T is; the reference count is atomic.
unsafe impl<T: Sync + Send> Send for ComRef<T> {}
// SAFETY: as above.
unsafe impl<T: Sync + Send> Sync for ComRef<T> {}

impl<T> ComRef<T> {
    /// Takes over a reference the caller already holds (from `create`).
    ///
    /// # Safety
    /// `ptr` must come from [`Iface::create`] and carry a reference that
    /// this value now owns.
    pub unsafe fn from_owned(ptr: *mut Iface<T>) -> Option<Self> {
        std::ptr::NonNull::new(ptr).map(ComRef)
    }

    /// Adds a reference to a live interface and owns it.
    pub fn from_borrowed(iface: &Iface<T>) -> Self {
        iface.add_ref();
        ComRef(std::ptr::NonNull::from(iface))
    }

    pub fn get(&self) -> &Iface<T> {
        // SAFETY: the reference held keeps the object alive.
        unsafe { self.0.as_ref() }
    }

    pub fn as_ptr(&self) -> *mut Iface<T> {
        self.0.as_ptr()
    }

    /// Returns a new reference for the game (an out parameter).
    pub fn to_game(&self) -> *mut Iface<T> {
        self.get().add_ref();
        self.as_ptr()
    }
}

impl<T> Clone for ComRef<T> {
    fn clone(&self) -> Self {
        ComRef::from_borrowed(self.get())
    }
}

impl<T> Drop for ComRef<T> {
    fn drop(&mut self) {
        // SAFETY: this value owns one reference.
        unsafe { Iface::release(self.0.as_ptr()) };
    }
}

/// A GUID as laid out in memory.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
        Guid {
            data1,
            data2,
            data3,
            data4,
        }
    }

    /// Reads a GUID the game passed by pointer.
    ///
    /// # Safety
    /// `ptr` must be null or point at 16 readable bytes.
    pub unsafe fn read(ptr: *const Guid) -> Option<Guid> {
        // SAFETY: per the contract above.
        (!ptr.is_null()).then(|| unsafe { ptr.read_unaligned() })
    }
}

impl std::fmt::Display for Guid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let d = self.data4;
        write!(
            f,
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            self.data1, self.data2, self.data3, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]
        )
    }
}

/// Writes an interface pointer to an out parameter.
///
/// # Safety
/// `out` must be null or writable.
pub unsafe fn write_out<T>(out: *mut *mut core::ffi::c_void, value: *mut T) {
    if !out.is_null() {
        // SAFETY: per the contract above.
        unsafe { *out = value.cast() };
    }
}

/// Logs the first few calls of one method.
pub fn trace_call(counter: &AtomicU32, args: std::fmt::Arguments<'_>) {
    const LIMIT: u32 = 8;
    let n = counter.fetch_add(1, Ordering::Relaxed);
    if n < LIMIT {
        log!("{args}");
    } else if n == LIMIT {
        log!("{args} (further calls not logged)");
    }
}

/// Logs the first calls of a method: `trace!("IFoo::Bar({x})")`.
macro_rules! trace {
    ($($arg:tt)*) => {{
        static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        $crate::x86::com::trace_call(&COUNTER, format_args!($($arg)*))
    }};
}
pub(crate) use trace;

/// Defines a method the HLE does not implement yet: it logs its first calls
/// and returns `$ret`. The argument names only fix the arity, which matters
/// because stdcall methods pop their own arguments.
macro_rules! unimplemented_method {
    ($name:ident, $label:literal, $ret:expr $(, $arg:ident)*) => {
        unsafe extern "system" fn $name(this: usize $(, $arg: usize)*) -> i32 {
            $(let _ = $arg;)*
            $crate::x86::com::trace!(concat!($label, " (this {:#x}) not implemented"), this);
            $ret
        }
    };
}
pub(crate) use unimplemented_method;

/// Builds a vtable from method items: `vtable![a, b, c]`.
macro_rules! vtable {
    ($($method:path),* $(,)?) => {
        std::sync::LazyLock::new(|| vec![$($method as *const () as usize),*])
    };
}
pub(crate) use vtable;
