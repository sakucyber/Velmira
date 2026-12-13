//! Reserve space for console and driver allocations before starting an
//! encoder. Sample the app and the encoder together during every shot.
use std::process::Child;

const LIMIT: u64 = 256_000_000;
const RESERVE: u64 = 24_000_000;
const ENCODER: u64 = 72_000_000;

pub(super) fn fits(child: Option<&Child>) -> bool {
    let Some(reader) = memory(None) else {
        return true;
    };
    let other = child.map_or(ENCODER, |c| memory(Some(c)).unwrap_or(ENCODER));
    reader.saturating_add(other) <= LIMIT - RESERVE
}

#[cfg(windows)]
fn memory(child: Option<&Child>) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    // SAFETY: this is an output-only POD. The current process pseudo-handle or
    // the borrowed child handle is valid for the duration of this call.
    unsafe {
        let mut data: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let size = std::mem::size_of_val(&data) as u32;
        data.cb = size;
        let handle = child.map_or_else(|| GetCurrentProcess(), |c| c.as_raw_handle());
        let ok = K32GetProcessMemoryInfo(
            handle,
            (&mut data as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            size,
        );
        (ok != 0).then_some(data.WorkingSetSize.max(data.PrivateUsage) as u64)
    }
}

#[cfg(target_os = "linux")]
fn memory(child: Option<&Child>) -> Option<u64> {
    let id = child.map_or_else(std::process::id, Child::id);
    let status = std::fs::read_to_string(format!("/proc/{id}/status")).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn memory(_: Option<&Child>) -> Option<u64> {
    None
}
