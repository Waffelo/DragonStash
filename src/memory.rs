//! Keeps freed memory from staying with the process.
#[cfg(target_env = "gnu")]
mod glibc {
    // From malloc.h, unchanged since they were added.
    pub const MMAP_THRESHOLD: i32 = -3;
    pub const ARENA_MAX: i32 = -8;
    unsafe extern "C" {
        pub fn mallopt(param: i32, value: i32) -> i32;
        pub fn malloc_trim(pad: usize) -> i32;
    }
}

/// Call before other threads start.
pub fn tune() {
    // SAFETY: Both calls only set allocator limits.
    #[cfg(target_env = "gnu")]
    unsafe {
        // glibc raises this limit after the first freed picture. Later ones
        // would then leave holes in the heap instead of going back.
        glibc::mallopt(glibc::MMAP_THRESHOLD, 128 * 1024);
        // By default every worker may keep a heap of its own.
        glibc::mallopt(glibc::ARENA_MAX, 4);
    }
}

/// Return free heap pages after a large amount of work, away from GTK.
pub fn trim() {
    #[cfg(target_env = "gnu")]
    gtk::gio::spawn_blocking(|| {
        // SAFETY: Safe from any thread. It only releases unused pages.
        unsafe { glibc::malloc_trim(0) }
    });
}
