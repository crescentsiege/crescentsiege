use std::ffi::c_void;
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use time::OffsetDateTime;

use super::{WriteResult, claim};

pub(super) type PathUnit = u8;

/// Room for the executable mappings, about 800 of them (SET-075).
#[cfg(target_os = "linux")]
pub(super) const EXTRA_BYTES: usize = 60 * 1024;
#[cfg(not(target_os = "linux"))]
pub(super) const EXTRA_BYTES: usize = 0;

/// What the handler reads `/proc/self/maps` into: a chunk, and the line being assembled (a longer line is cut).
pub(super) struct Scratch {
    #[cfg(target_os = "linux")]
    chunk: Box<[u8]>,
    #[cfg(target_os = "linux")]
    line: Box<[u8]>,
}

impl Scratch {
    pub(super) fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            chunk: vec![0; 4096].into_boxed_slice(),
            #[cfg(target_os = "linux")]
            line: vec![0; 1024].into_boxed_slice(),
        }
    }
}

pub(super) fn path_unit(byte: u8) -> PathUnit {
    byte
}

pub(super) fn encode_path(path: &Path) -> Vec<PathUnit> {
    path.as_os_str().as_bytes().to_vec()
}

pub(super) struct Clock {
    startup: OffsetDateTime,
}

impl Clock {
    pub(super) fn new() -> Self {
        Self {
            startup: OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc()),
        }
    }

    pub(super) fn now(&self) -> [u16; 6] {
        let mut clock = MaybeUninit::<libc::timespec>::uninit();
        // SAFETY: clock_gettime is async-signal-safe and initializes the timespec on success.
        let now = if unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, clock.as_mut_ptr()) } == 0 {
            // time_t is narrower on some supported Linux targets.
            #[allow(clippy::unnecessary_cast)]
            let seconds = unsafe { clock.assume_init() }.tv_sec as i64;
            // Use the startup offset to avoid consulting the timezone database in the handler.
            OffsetDateTime::from_unix_timestamp(seconds)
                .ok()
                .and_then(|time| time.checked_to_offset(self.startup.offset()))
                .unwrap_or(self.startup)
        } else {
            self.startup
        };
        [
            now.year() as u16,
            u16::from(u8::from(now.month())),
            u16::from(now.day()),
            u16::from(now.hour()),
            u16::from(now.minute()),
            u16::from(now.second()),
        ]
    }
}

const SIGNALS: [libc::c_int; 5] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGABRT,
];

pub(super) fn install() -> io::Result<()> {
    // SAFETY: sigaction gets an initialized action with a SA_SIGINFO-compatible
    // callback. SA_ONSTACK uses the alternate signal stack where one is available.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handle as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        libc::sigfillset(&mut action.sa_mask);
        let mut error = Ok(());
        for signal in SIGNALS {
            if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                error = Err(io::Error::last_os_error());
            }
        }
        error
    }
}

extern "C" fn handle(signal: libc::c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    let Some(report) = claim() else {
        // The first crashing thread is writing the report and will terminate
        // the process. A simultaneous fault must not cut that write short.
        loop {
            unsafe { libc::pause() };
        }
    };
    report.append(match signal {
        libc::SIGSEGV => b"Signal:    SIGSEGV\n",
        libc::SIGBUS => b"Signal:    SIGBUS\n",
        libc::SIGILL => b"Signal:    SIGILL\n",
        libc::SIGFPE => b"Signal:    SIGFPE\n",
        libc::SIGABRT => b"Signal:    SIGABRT\n",
        _ => b"Signal:    unknown\n",
    });
    report.number(b"Signal number: ", signal as usize, 10);

    // SAFETY: SA_SIGINFO supplies this signal record during the call. The
    // fault-address member is meaningful for hardware faults on these signals.
    if let Some(info) = unsafe { info.as_ref() }
        && info.si_code > 0
        && matches!(signal, libc::SIGSEGV | libc::SIGBUS | libc::SIGILL | libc::SIGFPE)
    {
        report.number(b"Fault address: ", unsafe { info.si_addr() } as usize, 16);
    }
    if let Some([instruction, stack]) = registers(context) {
        // These addresses come from the saved registers. No unwinding or
        // dereferencing the crashed thread's stack is safe here.
        report.append(b"\n--- Backtrace (raw registers) ---\n");
        report.number(b"Instruction pointer: ", instruction, 16);
        report.number(b"Stack pointer:       ", stack, 16);
    }
    #[cfg(target_os = "linux")]
    append_modules(report);
    report.write();

    // SAFETY: signal and raise are async-signal-safe. The original signal is
    // masked by sigaction, so the default action runs as soon as we return.
    unsafe {
        if libc::signal(signal, libc::SIG_DFL) == libc::SIG_ERR || libc::raise(signal) != 0 {
            libc::_exit(128 + signal);
        }
    }
}

/// Adds the crashed process's executable mappings from `/proc/self/maps`, one `start-end offset name` line each
/// (the name without its folders), so the next start can turn raw addresses into module names and offsets
/// (SET-075). Only async-signal-safe calls and the buffers allocated at installation are used.
#[cfg(target_os = "linux")]
fn append_modules(report: &mut super::Report) {
    let super::Report {
        bytes,
        len,
        scratch: Scratch { chunk, line },
        ..
    } = report;
    super::append(bytes, len, b"\n");
    super::append(bytes, len, crate::crash::modules::MODULES_SECTION.as_bytes());
    super::append(bytes, len, b"\n");
    // SAFETY: open is async-signal-safe and gets a NUL-terminated literal.
    let fd = unsafe { libc::open(c"/proc/self/maps".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        super::append(bytes, len, b"(the memory map could not be read)\n");
        return;
    }
    let mut line_len = 0;
    let mut complete = true;
    loop {
        // SAFETY: read is async-signal-safe and writes at most chunk.len() bytes into the chunk.
        let count = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if count < 0 && errno() == libc::EINTR {
            continue;
        }
        if count <= 0 {
            break;
        }
        for &byte in chunk.get(..count as usize).unwrap_or_default() {
            if byte == b'\n' {
                let cut = line_len > line.len();
                complete &= module_line(bytes, len, line.get(..line_len).unwrap_or_default(), cut);
                line_len = 0;
            } else {
                if let Some(slot) = line.get_mut(line_len) {
                    *slot = byte;
                }
                line_len += 1;
            }
        }
    }
    // SAFETY: fd was opened above and is closed once.
    unsafe { libc::close(fd) };
    if !complete {
        super::append(bytes, len, b"(more mappings did not fit)\n");
    }
}

/// Appends one maps line's module, if it is executable: `start-end offset name`. Returns false when it did not fit.
#[cfg(target_os = "linux")]
fn module_line(bytes: &mut [u8], len: &mut usize, line: &[u8], cut: bool) -> bool {
    // `start-end perms offset dev inode [path]`; the path may hold spaces.
    let mut fields = line.splitn(6, |&byte| byte == b' ');
    let (Some(range), Some(perms), Some(offset), Some(_dev), Some(_inode)) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return true;
    };
    if perms.get(2) != Some(&b'x') {
        return true;
    }
    let path = fields.next().unwrap_or_default().trim_ascii_start();
    let name: &[u8] = if cut {
        b"(long path)"
    } else if path.is_empty() {
        b"(anonymous)"
    } else {
        path.rsplit(|&byte| byte == b'/').next().unwrap_or(path)
    };
    // Keep room for the note that the list is incomplete.
    let needed = range.len() + offset.len() + name.len() + 3;
    if bytes.len().saturating_sub(*len) < needed + 32 {
        return false;
    }
    for part in [range, b" ", offset, b" ", name, b"\n"] {
        super::append(bytes, len, part);
    }
    true
}

fn registers(_context: *mut c_void) -> Option<[usize; 2]> {
    // SAFETY: the kernel supplies a ucontext_t to a SA_SIGINFO handler. Read
    // only the saved registers, whose layout is specific to each target.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    unsafe {
        let context = _context.cast::<libc::ucontext_t>().as_ref()?;
        let registers = &context.uc_mcontext.gregs;
        Some([
            *registers.get(libc::REG_RIP as usize)? as usize,
            *registers.get(libc::REG_RSP as usize)? as usize,
        ])
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    unsafe {
        let context = _context.cast::<libc::ucontext_t>().as_ref()?;
        Some([context.uc_mcontext.pc as usize, context.uc_mcontext.sp as usize])
    }
    #[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
    None
}

fn errno() -> libc::c_int {
    // SAFETY: these return a pointer to the calling thread's errno.
    #[cfg(target_os = "linux")]
    unsafe {
        *libc::__errno_location()
    }
    #[cfg(target_os = "macos")]
    unsafe {
        *libc::__error()
    }
}

pub(super) fn write(path: &[PathUnit], mut bytes: &[u8]) -> WriteResult {
    // SAFETY: path is initialized and NUL-terminated at installation. Exclusive
    // creation prevents overwriting another report or following a final symlink.
    unsafe {
        let fd = libc::open(
            path.as_ptr().cast(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        );
        if fd < 0 {
            return if errno() == libc::EEXIST {
                WriteResult::Exists
            } else {
                WriteResult::Done
            };
        }
        while !bytes.is_empty() {
            let count = libc::write(fd, bytes.as_ptr().cast(), bytes.len());
            if count < 0 && errno() == libc::EINTR {
                continue;
            }
            if count <= 0 {
                break;
            }
            bytes = bytes.get(count as usize..).unwrap_or_default();
        }
        libc::close(fd);
    }
    WriteResult::Done
}
