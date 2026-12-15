//! Module registry.
//!
//! Every feature is a [`Module`] with `start()` / `stop()`. A module that is
//! switched off holds nothing: no threads, timers, handles or sockets. The
//! [`Registry`] owns the modules, makes switching on and off idempotent, and
//! stops everything when it is dropped.
//!
//! The registry itself starts nothing: it is a plain container that only acts
//! when [`Registry::set_enabled`] or [`Registry::stop_all`] is called.

use std::fmt;

/// A feature that can be switched on and off.
///
/// Contract for implementers:
/// - `start` acquires every resource the module needs; `stop` releases all of
///   them (joins threads, drops handles) before it returns.
/// - If `start` fails it may leave partial resources behind; the registry then
///   calls `stop` straight away, so `stop` must cope with a half-started module.
/// - The registry never calls `start` on a running module or `stop` on a
///   stopped one, except for that clean-up call after a failed `start`.
pub trait Module: Send {
    /// Stable, unique id, e.g. `"sos"`.
    fn id(&self) -> &'static str;
    /// Acquire resources and begin work.
    fn start(&mut self) -> Result<(), ModuleError>;
    /// Release every resource. Must leave nothing alive.
    fn stop(&mut self);
}

/// Errors from the registry or from a module's `start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleError {
    /// A module with this id is already registered.
    DuplicateId(&'static str),
    /// No module with this id is registered.
    UnknownId(String),
    /// The module failed to start; it has been stopped again.
    StartFailed {
        /// Module id.
        id: &'static str,
        /// Reason given by the module.
        reason: String,
    },
}

impl fmt::Display for ModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateId(id) => write!(f, "module '{id}' is already registered"),
            Self::UnknownId(id) => write!(f, "no module '{id}'"),
            Self::StartFailed { id, reason } => write!(f, "module '{id}' failed to start: {reason}"),
        }
    }
}

impl std::error::Error for ModuleError {}

struct Entry {
    module: Box<dyn Module>,
    running: bool,
}

/// Owns every module and tracks which ones are running.
#[derive(Default)]
pub struct Registry {
    entries: Vec<Entry>,
}

impl Registry {
    /// An empty registry. Allocates nothing beyond the struct.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a module, switched off. Ids must be unique.
    pub fn register(&mut self, module: Box<dyn Module>) -> Result<(), ModuleError> {
        let id = module.id();
        if self.entries.iter().any(|e| e.module.id() == id) {
            return Err(ModuleError::DuplicateId(id));
        }
        self.entries.push(Entry { module, running: false });
        Ok(())
    }

    /// Switch a module on or off. Idempotent: switching on a running module or
    /// off a stopped one does nothing.
    pub fn set_enabled(&mut self, id: &str, on: bool) -> Result<(), ModuleError> {
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.module.id() == id)
            .ok_or_else(|| ModuleError::UnknownId(id.to_owned()))?;
        match (on, entry.running) {
            (true, false) => {
                if let Err(e) = entry.module.start() {
                    // Release whatever a half-done start acquired.
                    entry.module.stop();
                    let reason = match e {
                        ModuleError::StartFailed { reason, .. } => reason,
                        other => other.to_string(),
                    };
                    return Err(ModuleError::StartFailed { id: entry.module.id(), reason });
                }
                entry.running = true;
            }
            (false, true) => {
                entry.module.stop();
                entry.running = false;
            }
            _ => {}
        }
        Ok(())
    }

    /// Whether the module is running. `None` if no such module.
    pub fn is_running(&self, id: &str) -> Option<bool> {
        self.entries.iter().find(|e| e.module.id() == id).map(|e| e.running)
    }

    /// Ids of all registered modules, in registration order.
    pub fn ids(&self) -> Vec<&'static str> {
        self.entries.iter().map(|e| e.module.id()).collect()
    }

    /// Stop every running module, in reverse registration order.
    pub fn stop_all(&mut self) {
        for entry in self.entries.iter_mut().rev() {
            if entry.running {
                entry.module.stop();
                entry.running = false;
            }
        }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::mpsc::{self, RecvTimeoutError, Sender};
    use std::sync::Arc;
    use std::thread::JoinHandle;
    use std::time::Duration;

    /// Counts live resources. Every resource a test module acquires carries a
    /// `Tracked` guard; the count only drops when the resource is really gone.
    #[derive(Default)]
    struct Live {
        threads: AtomicUsize,
        timers: AtomicUsize,
        handles: AtomicUsize,
        starts: AtomicUsize,
        stops: AtomicUsize,
    }

    impl Live {
        fn total(&self) -> usize {
            self.threads.load(SeqCst) + self.timers.load(SeqCst) + self.handles.load(SeqCst)
        }
    }

    #[derive(Clone, Copy)]
    enum Kind {
        Thread,
        Timer,
        Handle,
    }

    struct Tracked {
        live: Arc<Live>,
        kind: Kind,
    }

    impl Tracked {
        fn new(live: &Arc<Live>, kind: Kind) -> Self {
            live.counter(kind).fetch_add(1, SeqCst);
            Self { live: live.clone(), kind }
        }
    }

    impl Live {
        fn counter(&self, kind: Kind) -> &AtomicUsize {
            match kind {
                Kind::Thread => &self.threads,
                Kind::Timer => &self.timers,
                Kind::Handle => &self.handles,
            }
        }
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.live.counter(self.kind).fetch_sub(1, SeqCst);
        }
    }

    /// A module that, while on, runs a real worker thread with a real periodic
    /// timer (recv_timeout loop) and holds an open handle (a channel end).
    struct Probe {
        id: &'static str,
        live: Arc<Live>,
        worker: Option<(Sender<()>, JoinHandle<()>)>,
        handle: Option<Tracked>,
        fail_start: bool,
    }

    impl Probe {
        fn new(id: &'static str, live: &Arc<Live>) -> Self {
            Self { id, live: live.clone(), worker: None, handle: None, fail_start: false }
        }
    }

    impl Module for Probe {
        fn id(&self) -> &'static str {
            self.id
        }

        fn start(&mut self) -> Result<(), ModuleError> {
            // The registry must never double-start.
            assert!(self.worker.is_none() && self.handle.is_none(), "start on a running module");
            self.live.starts.fetch_add(1, SeqCst);
            self.handle = Some(Tracked::new(&self.live, Kind::Handle));
            let (tx, rx) = mpsc::channel::<()>();
            let live = self.live.clone();
            let (ready_tx, ready_rx) = mpsc::channel::<()>();
            let join = std::thread::spawn(move || {
                let _thread = Tracked::new(&live, Kind::Thread);
                let _timer = Tracked::new(&live, Kind::Timer);
                ready_tx.send(()).unwrap();
                // Timer tick every 5 ms until told to stop (or the sender is gone).
                while let Err(RecvTimeoutError::Timeout) = rx.recv_timeout(Duration::from_millis(5)) {}
            });
            ready_rx.recv().unwrap();
            self.worker = Some((tx, join));
            if self.fail_start {
                return Err(ModuleError::StartFailed { id: self.id, reason: "test failure".into() });
            }
            Ok(())
        }

        fn stop(&mut self) {
            self.live.stops.fetch_add(1, SeqCst);
            if let Some((tx, join)) = self.worker.take() {
                let _ = tx.send(());
                join.join().unwrap();
            }
            self.handle = None;
        }
    }

    fn setup() -> (Registry, Arc<Live>) {
        let live = Arc::new(Live::default());
        let mut reg = Registry::new();
        reg.register(Box::new(Probe::new("probe", &live))).unwrap();
        (reg, live)
    }

    #[test]
    fn registered_module_is_off_and_holds_nothing() {
        let (reg, live) = setup();
        assert_eq!(reg.is_running("probe"), Some(false));
        assert_eq!(live.total(), 0);
        assert_eq!(live.starts.load(SeqCst), 0);
    }

    #[test]
    fn on_holds_resources_off_holds_none() {
        let (mut reg, live) = setup();
        reg.set_enabled("probe", true).unwrap();
        assert_eq!(reg.is_running("probe"), Some(true));
        assert_eq!(live.threads.load(SeqCst), 1);
        assert_eq!(live.timers.load(SeqCst), 1);
        assert_eq!(live.handles.load(SeqCst), 1);

        reg.set_enabled("probe", false).unwrap();
        assert_eq!(reg.is_running("probe"), Some(false));
        assert_eq!(live.total(), 0, "switched-off module still holds resources");
    }

    #[test]
    fn start_and_stop_are_idempotent() {
        let (mut reg, live) = setup();
        for _ in 0..3 {
            reg.set_enabled("probe", true).unwrap();
        }
        assert_eq!(live.starts.load(SeqCst), 1);
        assert_eq!(live.threads.load(SeqCst), 1);
        for _ in 0..3 {
            reg.set_enabled("probe", false).unwrap();
        }
        assert_eq!(live.stops.load(SeqCst), 1);
        assert_eq!(live.total(), 0);
        // Stopping a never-started module does nothing.
        let (mut reg2, live2) = setup();
        reg2.set_enabled("probe", false).unwrap();
        assert_eq!(live2.stops.load(SeqCst), 0);
    }

    #[test]
    fn repeated_cycles_leak_nothing() {
        let (mut reg, live) = setup();
        for _ in 0..20 {
            reg.set_enabled("probe", true).unwrap();
            assert_eq!(live.total(), 3);
            reg.set_enabled("probe", false).unwrap();
            assert_eq!(live.total(), 0);
        }
        assert_eq!(live.starts.load(SeqCst), 20);
        assert_eq!(live.stops.load(SeqCst), 20);
    }

    #[test]
    fn failed_start_is_cleaned_up() {
        let live = Arc::new(Live::default());
        let mut reg = Registry::new();
        let mut p = Probe::new("bad", &live);
        p.fail_start = true;
        reg.register(Box::new(p)).unwrap();
        let err = reg.set_enabled("bad", true).unwrap_err();
        assert_eq!(err, ModuleError::StartFailed { id: "bad", reason: "test failure".into() });
        assert_eq!(reg.is_running("bad"), Some(false));
        assert_eq!(live.total(), 0, "failed start left resources alive");
    }

    #[test]
    fn stop_all_and_drop_release_everything() {
        let live = Arc::new(Live::default());
        let mut reg = Registry::new();
        reg.register(Box::new(Probe::new("a", &live))).unwrap();
        reg.register(Box::new(Probe::new("b", &live))).unwrap();
        reg.set_enabled("a", true).unwrap();
        reg.set_enabled("b", true).unwrap();
        assert_eq!(live.threads.load(SeqCst), 2);
        reg.stop_all();
        assert_eq!(live.total(), 0);
        assert_eq!(reg.is_running("a"), Some(false));

        reg.set_enabled("b", true).unwrap();
        assert_eq!(live.total(), 3);
        drop(reg);
        assert_eq!(live.total(), 0, "dropping the registry left resources alive");
    }

    #[test]
    fn duplicate_and_unknown_ids_are_errors() {
        let (mut reg, live) = setup();
        assert_eq!(
            reg.register(Box::new(Probe::new("probe", &live))),
            Err(ModuleError::DuplicateId("probe"))
        );
        assert_eq!(reg.set_enabled("nope", true), Err(ModuleError::UnknownId("nope".into())));
        assert_eq!(reg.is_running("nope"), None);
        assert_eq!(reg.ids(), vec!["probe"]);
    }
}
