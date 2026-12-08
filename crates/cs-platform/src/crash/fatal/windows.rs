use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_FILE_EXISTS, EXCEPTION_ACCESS_VIOLATION, EXCEPTION_IN_PAGE_ERROR, GENERIC_WRITE,
        GetLastError, INVALID_HANDLE_VALUE, SYSTEMTIME,
    },
    Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, WriteFile},
    System::{
        Diagnostics::Debug::{EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, SetUnhandledExceptionFilter},
        SystemInformation::GetLocalTime,
    },
};

use super::{WriteResult, claim};

pub(super) type PathUnit = u16;

/// The handler records no module list on Windows (SET-075: the next start says so).
pub(super) const EXTRA_BYTES: usize = 0;

/// The handler needs no buffers beyond the report's.
pub(super) struct Scratch;

impl Scratch {
    pub(super) fn new() -> Self {
        Self
    }
}

pub(super) fn path_unit(byte: u8) -> PathUnit {
    u16::from(byte)
}

pub(super) fn encode_path(path: &Path) -> Vec<PathUnit> {
    path.as_os_str().encode_wide().collect()
}

pub(super) struct Clock;

impl Clock {
    pub(super) fn new() -> Self {
        Self
    }

    pub(super) fn now(&self) -> [u16; 6] {
        let mut now = SYSTEMTIME::default();
        // SAFETY: now is writable SYSTEMTIME storage.
        unsafe { GetLocalTime(&mut now) };
        [
            now.wYear,
            now.wMonth,
            now.wDay,
            now.wHour,
            now.wMinute,
            now.wSecond,
        ]
    }
}

pub(super) fn install() -> io::Result<()> {
    // SAFETY: handle has the ABI required by SetUnhandledExceptionFilter.
    unsafe { SetUnhandledExceptionFilter(Some(handle)) };
    Ok(())
}

unsafe extern "system" fn handle(exception: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: SEH owns the exception pointers for the duration of the callback.
    if let Some(record) = unsafe { exception.as_ref().and_then(|info| info.ExceptionRecord.as_ref()) }
        && let Some(report) = claim()
    {
        report.number(b"Exception code: ", record.ExceptionCode as u32 as usize, 16);
        if matches!(
            record.ExceptionCode,
            EXCEPTION_ACCESS_VIOLATION | EXCEPTION_IN_PAGE_ERROR
        ) && record.NumberParameters >= 2
            && let Some(&address) = record.ExceptionInformation.get(1)
        {
            report.number(b"Fault address:   ", address, 16);
        }
        report.append(b"\n--- Backtrace (raw address) ---\n");
        report.number(b"Instruction pointer: ", record.ExceptionAddress as usize, 16);
        report.write();
    }
    // Continue OS handling of the original exception and preserve its exit code.
    EXCEPTION_CONTINUE_SEARCH
}

pub(super) fn write(path: &[PathUnit], mut bytes: &[u8]) -> WriteResult {
    // SAFETY: path is initialized and NUL-terminated at installation. The handle
    // is used only on success, with synchronous writes from the live report buffer.
    unsafe {
        let file = CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ,
            ptr::null(),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        if file == INVALID_HANDLE_VALUE {
            return if GetLastError() == ERROR_FILE_EXISTS {
                WriteResult::Exists
            } else {
                WriteResult::Done
            };
        }
        while !bytes.is_empty() {
            let mut count = 0;
            if WriteFile(
                file,
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut count,
                ptr::null_mut(),
            ) == 0
                || count == 0
            {
                break;
            }
            bytes = bytes.get(count as usize..).unwrap_or_default();
        }
        CloseHandle(file);
    }
    WriteResult::Done
}
