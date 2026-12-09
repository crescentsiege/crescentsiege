use std::cell::RefCell;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use tracing::Level;
use tracing_subscriber::fmt::writer::OptionalWriter;

thread_local! {
    static ACTIVE_LOG: RefCell<Option<Log>> = const { RefCell::new(None) };
}

/// The idle dispatcher kept registered beside the global default, once that is installed.
static IDLE: OnceLock<tracing::Dispatch> = OnceLock::new();

#[derive(Clone, Default)]
pub(super) struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    pub(super) fn bytes(&self) -> MutexGuard<'_, Vec<u8>> {
        self.0.lock().unwrap()
    }

    pub(super) fn attach_to_thread(&self) {
        ACTIVE_LOG.with(|active| {
            let mut active = active.borrow_mut();
            assert!(active.is_none(), "this thread already has an active log capture");
            *active = Some(self.clone());
        });
    }
}

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// The guard must clear the capture on the thread that started it.
pub(super) struct CaptureGuard(PhantomData<Rc<()>>);

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        ACTIVE_LOG.with(|active| active.replace(None));
    }
}

pub(super) fn capture() -> (Log, CaptureGuard) {
    IDLE.get_or_init(|| {
        // Callsite interest is process-wide. Select the test buffer at write time. An idle second dispatcher,
        // registered first and kept, makes every call site's interest the union of all registered subscribers', so
        // a call site another thread reaches while the global default is being installed is not cached as
        // unwanted.
        let idle = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(Level::TRACE)
            .with_ansi(false)
            .with_writer(|| match ACTIVE_LOG.with(|active| active.borrow().clone()) {
                Some(log) => OptionalWriter::A(log),
                None => OptionalWriter::B(io::sink()),
            })
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        idle
    });
    let log = Log::default();
    log.attach_to_thread();
    (log, CaptureGuard(PhantomData))
}
