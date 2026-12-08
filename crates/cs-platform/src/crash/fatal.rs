//! The OS callback owns its buffers for the remainder of the process. The only
//! unsafe code here is the native callback, its context access, and the OS calls.
#![allow(unsafe_code)]

use std::io;
use std::ptr;
use std::sync::{
    Mutex,
    atomic::{AtomicPtr, Ordering},
};

use super::CrashSettings;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

const NAME: &[u8; 25] = b"crash-00000000-000000.txt";
const MAX_NAME: usize = NAME.len() + 4; // Optional -NNN on a same-second collision.

static INSTALLED: Mutex<bool> = Mutex::new(false);
static REPORT: AtomicPtr<Report> = AtomicPtr::new(ptr::null_mut());

#[derive(PartialEq, Eq)]
enum WriteResult {
    Exists,
    Done,
}

/// The report's buffer: 4 KiB for the header and the fault, then what the OS lets the handler add (on Linux, the
/// executable mappings, so the next start can name the modules: SET-075).
const REPORT_BYTES: usize = 4096 + os::EXTRA_BYTES;

struct Report {
    path: Box<[os::PathUnit]>,
    name_start: usize,
    startup_time: os::Clock,
    bytes: Box<[u8]>,
    len: usize,
    /// Buffers the handler works in, allocated at installation.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "only the Linux handler needs buffers")
    )]
    scratch: os::Scratch,
}

pub(super) fn install(settings: &CrashSettings) -> io::Result<()> {
    let mut installed = INSTALLED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *installed {
        return Ok(());
    }
    std::fs::create_dir_all(&settings.logs_dir)?;
    let path = std::fs::canonicalize(&settings.logs_dir)?.join("crash-");
    let mut path = os::encode_path(&path);
    let name_start = path.len() - b"crash-".len();
    if path.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "NUL in crash report path",
        ));
    }
    path.resize(name_start + MAX_NAME + 1, 0);
    let mut report = Box::new(Report {
        path: path.into_boxed_slice(),
        name_start,
        startup_time: os::Clock::new(),
        bytes: vec![0; REPORT_BYTES].into_boxed_slice(),
        len: 0,
        scratch: os::Scratch::new(),
    });
    let header = format!(
        "{}Program:   {} {}\nOS:        {}\nCPU Arch:  {}\n\n{}\n",
        super::REPORT_HEADER,
        settings.program_name,
        settings.program_version,
        super::describe_os(),
        std::env::consts::ARCH,
        super::modules::FATAL_SECTION,
    );
    report.append(
        header
            .as_bytes()
            .get(..header.floor_char_boundary(3072))
            .unwrap_or(header.as_bytes()),
    );

    // Publish the complete buffers before the OS can enter the handler. The
    // winning callback takes ownership via the atomic swap and never frees them.
    REPORT.store(Box::into_raw(report), Ordering::Release);
    *installed = true;
    os::install()
}

fn claim() -> Option<&'static mut Report> {
    let report = REPORT.swap(ptr::null_mut(), Ordering::AcqRel);
    // SAFETY: null or the one live allocation published by install. Exactly one
    // handler obtains that pointer, and the allocation lives until process exit.
    unsafe { report.as_mut() }
}

impl Report {
    fn append(&mut self, bytes: &[u8]) {
        append(&mut self.bytes, &mut self.len, bytes);
    }

    fn number(&mut self, label: &[u8], value: usize, radix: u8) {
        let mut digits = [0; usize::BITS as usize];
        let mut start = digits.len();
        let mut value = value;
        for digit in digits.iter_mut().rev() {
            let remainder = (value % usize::from(radix)) as u8;
            *digit = ascii_digit(remainder);
            value /= usize::from(radix);
            start -= 1;
            if value == 0 {
                break;
            }
        }
        self.append(label);
        if radix == 16 {
            self.append(b"0x");
        }
        self.append(digits.get(start..).unwrap_or_default());
        self.append(b"\n");
    }

    fn write(&mut self) {
        let [year, month, day, hour, minute, second] = self.startup_time.now();
        let Some(name) = self.path.get_mut(self.name_start..) else {
            return;
        };
        for (dst, &src) in name.iter_mut().zip(NAME) {
            *dst = os::path_unit(src);
        }
        let fields = [
            (6..10, year),
            (10..12, month),
            (12..14, day),
            (15..17, hour),
            (17..19, minute),
            (19..21, second),
        ];
        for (range, value) in fields {
            if let Some(field) = name.get_mut(range) {
                decimal(field, value);
            }
        }
        let bytes = self.bytes.get(..self.len).unwrap_or_default();
        if os::write(&self.path, bytes) != WriteResult::Exists {
            return;
        }
        for attempt in 1..=999 {
            let Some(name) = self.path.get_mut(self.name_start..) else {
                return;
            };
            if let Some(suffix) = name.get_mut(21..26) {
                for (dst, src) in suffix.iter_mut().zip(*b"-000.") {
                    *dst = os::path_unit(src);
                }
            }
            if let Some(field) = name.get_mut(22..25) {
                decimal(field, attempt);
            }
            if let Some(ext) = name.get_mut(26..29) {
                for (dst, src) in ext.iter_mut().zip(*b"txt") {
                    *dst = os::path_unit(src);
                }
            }
            if os::write(&self.path, bytes) != WriteResult::Exists {
                break;
            }
        }
    }
}

/// Copies what fits of `bytes` to `buffer` after its first `len` bytes.
fn append(buffer: &mut [u8], len: &mut usize, bytes: &[u8]) {
    if let Some(tail) = buffer.get_mut(*len..) {
        for (dst, src) in tail.iter_mut().zip(bytes) {
            *dst = *src;
            *len += 1;
        }
    }
}

fn ascii_digit(digit: u8) -> u8 {
    if digit < 10 {
        b'0' + digit
    } else {
        b'a' + digit - 10
    }
}

fn decimal(field: &mut [os::PathUnit], mut value: u16) {
    for dst in field.iter_mut().rev() {
        *dst = os::path_unit(ascii_digit((value % 10) as u8));
        value /= 10;
    }
}
