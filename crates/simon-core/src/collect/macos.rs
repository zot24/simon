//! macOS-specific collection: kernel memory-pressure level.

use simon_plugin_api::Pressure;

/// Reads `kern.memorystatus_vm_pressure_level`: 1 = normal, 2 = warn,
/// 4 = critical. Returns `None` on any failure so callers fall back to
/// threshold-based pressure.
#[cfg(target_os = "macos")]
pub fn memory_pressure_level() -> Option<Pressure> {
    let mut level: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    let name = c"kern.memorystatus_vm_pressure_level";
    // SAFETY: sysctlbyname with a valid NUL-terminated name, a correctly
    // sized out-buffer for a c_int, and no new value (read-only query).
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&raw mut level).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    match level {
        1 => Some(Pressure::Ok),
        2 => Some(Pressure::Warn),
        4 => Some(Pressure::Critical),
        _ => None,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn memory_pressure_level() -> Option<Pressure> {
    None
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn pressure_level_reads() {
        // On a live Mac this sysctl exists; any of the three levels is valid.
        assert!(super::memory_pressure_level().is_some());
    }
}
