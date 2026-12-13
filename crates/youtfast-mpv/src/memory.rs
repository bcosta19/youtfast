//! Process allocator tuning and heap trimming for libmpv's playback buffers.
//!
//! On Linux with glibc, libmpv and FFmpeg allocate and free tens to hundreds
//! of megabytes of demuxer packets and decoded video frames across worker
//! threads created per file load. Without bounding per-thread arenas and
//! `M_MMAP_THRESHOLD`, glibc ratchets `M_MMAP_THRESHOLD` up to 32 MiB and
//! keeps freed pages resident across opens and resolution reloads.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod imp {
    use std::ffi::c_int;
    use std::sync::Once;

    // From `<malloc.h>` on glibc Linux.
    const M_MMAP_THRESHOLD: c_int = -3;
    const M_ARENA_MAX: c_int = -8;
    // Keep large demuxer/frame allocations eligible for mmap/munmap instead of
    // letting glibc's dynamic threshold ratchet up to 32 MiB.
    const MMAP_THRESHOLD_BYTES: c_int = 128 * 1024;
    // Limit arena proliferation when libmpv/FFmpeg spawns fresh worker threads
    // on each video open or resolution switch.
    const ARENA_MAX: c_int = 2;

    unsafe extern "C" {
        fn mallopt(param: c_int, value: c_int) -> c_int;
        fn malloc_trim(pad: usize) -> c_int;
    }

    static CONFIGURED: Once = Once::new();

    pub fn configure_allocator() {
        CONFIGURED.call_once(|| {
            // Respect explicit environment overrides when the user sets them.
            if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
                // SAFETY: `M_ARENA_MAX` takes a positive arena limit.
                unsafe {
                    let _ = mallopt(M_ARENA_MAX, ARENA_MAX);
                }
            }
            if std::env::var_os("MALLOC_MMAP_THRESHOLD_").is_none() {
                // SAFETY: `M_MMAP_THRESHOLD` takes a byte threshold and disables
                // dynamic threshold growth in glibc.
                unsafe {
                    let _ = mallopt(M_MMAP_THRESHOLD, MMAP_THRESHOLD_BYTES);
                }
            }
        });
    }

    pub(crate) fn trim_heap() {
        // SAFETY: `malloc_trim(0)` is thread-safe in glibc and releases unused
        // top-of-heap and madvise-eligible pages back to the OS.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
mod imp {
    pub fn configure_allocator() {}
    pub(crate) fn trim_heap() {}
}

/// Tunes the platform C allocator (glibc on Linux) before worker threads start
/// so libmpv's playback buffers return to the OS instead of staying retained in
/// per-thread arenas. Safe to call multiple times.
pub use imp::configure_allocator;

/// Hints to the platform C allocator to release freed heap pages back to the OS.
pub(crate) use imp::trim_heap;

/// Below a tenth of installed memory available (between 256 MiB and 1 GiB),
/// playback and thumbnail caches shrink. They grow back only once half as
/// much again is available, so a machine near the line does not flip on
/// every sample.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn short_of_memory(available: u64, total: u64, previous: bool) -> bool {
    let floor = (total / 10).clamp(256 << 20, 1 << 30);
    available < if previous { floor + floor / 2 } else { floor }
}

/// System pressure for shrinking playback and thumbnail caches, given the
/// previous answer. Unsupported platforms or unavailable counters leave
/// ordinary cache limits in force.
#[cfg(target_os = "linux")]
pub fn memory_pressure(previous: bool) -> bool {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| available_memory(&info))
        .is_some_and(|(available, total)| short_of_memory(available, total, previous))
}

/// `(MemAvailable, MemTotal)` in bytes. Unlike `MemFree`, `MemAvailable`
/// counts the page cache the kernel can reclaim.
#[cfg(any(target_os = "linux", test))]
fn available_memory(info: &str) -> Option<(u64, u64)> {
    let bytes = |name: &str| {
        info.lines()
            .find_map(|line| line.strip_prefix(name))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
            .map(|kib| kib * 1024)
    };
    Some((bytes("MemAvailable:")?, bytes("MemTotal:")?))
}

/// The kernel's pressure levels already have their own hysteresis.
#[cfg(target_os = "macos")]
pub fn memory_pressure(_previous: bool) -> bool {
    use std::ffi::{c_char, c_int, c_void};
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            old: *mut c_void,
            len: *mut usize,
            new: *mut c_void,
            new_len: usize,
        ) -> c_int;
    }
    let mut level: c_int = 0;
    let mut len = size_of::<c_int>();
    // SAFETY: the NUL-terminated key is static, the writable buffer has `len`
    // bytes and null new data makes this a read-only query.
    let result = unsafe {
        sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&raw mut level).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    result == 0 && len == size_of::<c_int>() && level > 1
}

/// Query physical availability without counting virtual address space.
#[cfg(target_os = "windows")]
pub fn memory_pressure(previous: bool) -> bool {
    #[repr(C)]
    #[derive(Default)]
    struct MemoryStatus {
        length: u32,
        load: u32,
        total_phys: u64,
        available_phys: u64,
        remaining_fields: [u64; 5],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
    }
    let mut status = MemoryStatus {
        length: size_of::<MemoryStatus>() as u32,
        ..Default::default()
    };
    // SAFETY: initialized, writable MEMORYSTATUSEX layout with dwLength set.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    ok != 0 && short_of_memory(status.available_phys, status.total_phys, previous)
}

/// No pressure signal on these platforms.
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn memory_pressure(_previous: bool) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_needs_more_memory_to_end_than_to_begin() {
        let total = 8 << 30;
        assert!(short_of_memory(700 << 20, total, false));
        assert!(!short_of_memory(1000 << 20, total, false));
        assert!(short_of_memory(1000 << 20, total, true));
        assert!(!short_of_memory(1300 << 20, total, true));
    }

    #[test]
    fn available_memory_includes_reclaimable_cache() {
        assert_eq!(
            available_memory("MemTotal: 8000000 kB\nMemFree: 10000 kB\nMemAvailable: 2000000 kB"),
            Some((2_048_000_000, 8_192_000_000))
        );
        assert_eq!(available_memory("MemTotal: 8000000 kB"), None);
    }
}
