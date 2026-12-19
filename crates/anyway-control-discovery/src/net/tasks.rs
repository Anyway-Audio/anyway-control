// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The async face: each type runs the blocking core on a thread of its
//! own, which owns the engine's clone, and talks to it over tokio's
//! channels. No call here blocks a runtime thread, and no engine clone is
//! dropped on one.
//!
//! Threads, not tasks: the engine's calls block (anyway-dns answers
//! each command through its driver thread, and a browse waits in
//! `recv_timeout`), and so does dropping its last handle (up to 1.5 s).
//! A thread of our own runs them whether or not a runtime is present,
//! and costs nothing on the runtime's blocking pool.

use std::io;
use std::string::String;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use std::vec::Vec;

use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};

use super::announce::{AnnouncedService, Announcer, Listener, Skipped};
use super::browse::{
    find_unless, BlockingBrowser, BrowseOptions, DeviceEvent, FindError, FindOptions, Found,
};
use super::engine::{Engine, EngineError, Wake};
use crate::{AnywayKeyError, AnywayKeys, Candidate, Transport};

/// How often the announcement's thread looks at the names the engine
/// claims (real time) while a service probes or a rename is under way,
/// when the engine gives no wake ([`EngineRegistration::wake_on_change`](super::EngineRegistration::wake_on_change)):
/// a rename of one service then reaches its siblings within about this.
pub const ANNOUNCE_TICK: Duration = Duration::from_millis(50);

/// How often an idle announcement looks (real time), when its engine
/// gives no wake: once every service is live under one name. With a
/// waking engine, a fallback only.
pub const IDLE_TICK: Duration = Duration::from_secs(5);

/// The longest a browse thread waits in the engine before it looks
/// whether its consumer is gone (the engine's time).
const BROWSE_SLICE: Duration = Duration::from_millis(200);

/// Events a [`DeviceBrowser`] holds for a slow consumer; past it its
/// thread waits, and the engine's own bounded queue holds the rest.
pub const BROWSE_QUEUE: usize = 16;

/// Resolves a [`Connector`] holds waiting; past it `resolve` fails at
/// once.
const CONNECT_QUEUE: usize = 4;

fn spawn_error(e: &io::Error) -> EngineError {
    EngineError::Refused(std::format!("could not start a thread: {e}"))
}

// ---- Announcement ---------------------------------------------------------

/// What an [`Announcement`] is doing, as its thread last published it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AnnouncementState {
    /// The device name, as last given (a rename does not change it).
    /// Empty until the first is given (`announce_server` reads it from
    /// the device).
    pub device_name: String,
    /// The instance name announced now; `None` before the first device
    /// name.
    pub instance: Option<String>,
    /// The services announced, with the name the engine claims for each.
    pub services: Vec<AnnouncedService>,
    /// The listeners not announced, and why.
    pub skipped: Vec<Skipped>,
    /// Every service is live under `instance` (probing done).
    pub live: bool,
    /// Why the Anyway keys given last are not announced: they did not
    /// validate ([`AnywayKeys::validate`], or too long for a record), so
    /// the services carry the keys they had (none at the start). `None`
    /// when they are announced (or waiting for the rate limit of
    /// [`Announcer::set_anyway`]).
    pub anyway_error: Option<AnywayKeyError>,
    /// The thread has ended: every service withdrawn.
    pub stopped: bool,
    /// Why it ended, once it has.
    pub ended: Option<AnnouncementEnd>,
}

/// Why an [`Announcement`] ended.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnnouncementEnd {
    /// Closed or dropped by its owner.
    Closed,
    /// The engine failed underneath it: [`EngineError::Stopped`] when it
    /// stopped.
    Engine(EngineError),
    /// Its thread panicked (and the services were withdrawn as it
    /// unwound); the panic's text.
    Panicked(String),
}

pub(crate) enum Command {
    /// The device name, and the model name (`None`: kept).
    Names {
        device: String,
        model: Option<String>,
    },
    /// The Anyway keys, changed (already validated).
    Anyway(Option<AnywayKeys>),
    /// The engine says a registration changed, or it stopped.
    Wake,
    Stop,
}

/// A device announced, driving itself: one DNS-SD service per listener,
/// all under one instance name, renamed together after a conflict with
/// the device name kept, following the device name, withdrawn (goodbye)
/// when dropped. See [`Announcer`] for the rules: this type owns one on
/// a thread of its own, which moves every service to the name a conflict
/// gave one of them. Nothing depends on the caller.
///
/// The thread sleeps until a command, or the engine's wake when its
/// registrations take one; with an engine that gives none (such as
/// [`AnywayEngine`](super::AnywayEngine)) it looks every
/// [`ANNOUNCE_TICK`] until every service is live under one name, then
/// every [`IDLE_TICK`]. It also asks the engine whether it runs
/// ([`Engine::check`]) each time it wakes: an engine stopped underneath
/// ends it, and so does a panic in it, each with
/// [`AnnouncementState::ended`] saying so.
///
/// Dropping it never blocks: its thread withdraws the services and drops
/// the engine's clone (which, if it was the last, blocks that thread
/// while the goodbyes go out, up to 1.5 s). [`Announcement::close`] waits
/// for that.
#[derive(Debug)]
pub struct Announcement {
    commands: std_mpsc::Sender<Command>,
    state: watch::Receiver<AnnouncementState>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Announcement {
    /// Announces a device named `device_name` (else `model_name`) with
    /// these listeners, as [`Announcer::start`] does, on a thread of its
    /// own. Returns at once; [`Announcement::state`] shows the services
    /// once the thread has registered them ([`Announcement::changed`]).
    pub fn start<E: Engine>(
        engine: &E,
        device_name: &str,
        model_name: &str,
        listeners: &[Listener],
    ) -> Announcement {
        let a = Announcement::start_unnamed(engine, listeners, None);
        a.set_names(device_name, model_name);
        a
    }

    /// As [`Announcement::start`], with the Anyway keys added to every
    /// service's TXT record (see [`Announcer::start_with`]).
    ///
    /// # Errors
    ///
    /// [`AnywayKeyError::Fw`]: nothing is announced and no thread starts.
    pub fn start_with<E: Engine>(
        engine: &E,
        device_name: &str,
        model_name: &str,
        listeners: &[Listener],
        anyway: Option<&AnywayKeys>,
    ) -> Result<Announcement, AnywayKeyError> {
        if let Some(k) = anyway {
            k.validate()?;
        }
        let a = Announcement::start_unnamed(engine, listeners, anyway.cloned());
        a.set_names(device_name, model_name);
        Ok(a)
    }

    /// Changes the Anyway keys, for example the state bits `st` when a
    /// device lock goes on (`None` takes them off). The thread updates
    /// every service's record in place, with no goodbye, at most ten
    /// times a minute, the latest keys winning (see
    /// [`Announcer::set_anyway`]).
    ///
    /// # Errors
    ///
    /// [`AnywayKeyError::Fw`] or [`AnywayKeyError::Version`]: nothing is
    /// changed. A record too long ([`AnywayKeyError::TooLong`]) cannot
    /// arise from keys this validates and a path this crate accepts; if
    /// it did, [`AnnouncementState::anyway_error`] says so.
    pub fn set_anyway(&self, anyway: Option<&AnywayKeys>) -> Result<(), AnywayKeyError> {
        if let Some(k) = anyway {
            k.validate()?;
        }
        self.send(Command::Anyway(anyway.cloned()));
        Ok(())
    }

    /// As [`Announcement::start`], with nothing registered until the
    /// first names come ([`Announcement::set_names`]).
    pub(crate) fn start_unnamed<E: Engine>(
        engine: &E,
        listeners: &[Listener],
        anyway: Option<AnywayKeys>,
    ) -> Announcement {
        let (commands, inbox) = std_mpsc::channel();
        let (publish, state) = watch::channel(AnnouncementState::default());
        let engine = engine.clone();
        let listeners = listeners.to_vec();
        let wake = waker(commands.clone());
        let spawned = thread::Builder::new()
            .name("aes70-announce".into())
            .spawn(move || drive(engine, listeners, anyway, inbox, wake, publish));
        // No thread: nothing is announced, and the state says stopped.
        let thread = match spawned {
            Ok(t) => Some(t),
            Err(e) => {
                let (publish, empty) = watch::channel(AnnouncementState {
                    stopped: true,
                    ended: Some(AnnouncementEnd::Engine(spawn_error(&e))),
                    ..AnnouncementState::default()
                });
                drop(publish);
                return Announcement {
                    commands,
                    state: empty,
                    thread: None,
                };
            }
        };
        Announcement {
            commands,
            state,
            thread,
        }
    }

    fn send(&self, c: Command) {
        // The thread gone: nothing to tell.
        let _ = self.commands.send(c);
    }

    #[cfg_attr(not(feature = "server"), allow(dead_code))]
    pub(crate) fn commands(&self) -> std_mpsc::Sender<Command> {
        self.commands.clone()
    }

    #[cfg_attr(not(feature = "server"), allow(dead_code))]
    pub(crate) fn watch(&self) -> watch::Receiver<AnnouncementState> {
        self.state.clone()
    }

    /// Follows a change of the device name (see
    /// [`Announcer::set_device_name`]); the model name kept.
    pub fn set_device_name(&self, device_name: &str) {
        self.send(Command::Names {
            device: String::from(device_name),
            model: None,
        });
    }

    /// Follows a change of both names.
    pub fn set_names(&self, device_name: &str, model_name: &str) {
        self.send(Command::Names {
            device: String::from(device_name),
            model: Some(String::from(model_name)),
        });
    }

    /// A receiver of its state, which outlives the announcement: its last
    /// value is the state the thread ended in.
    pub fn subscribe(&self) -> watch::Receiver<AnnouncementState> {
        self.state.clone()
    }

    /// What it is doing now.
    pub fn state(&self) -> AnnouncementState {
        self.state.borrow().clone()
    }

    /// Waits for the state to change. False once the thread has ended
    /// (and published its last state).
    pub async fn changed(&mut self) -> bool {
        self.state.changed().await.is_ok()
    }

    /// Withdraws every service and waits, blocking, for the thread to end
    /// (the goodbyes handed to the engine, the engine's clone dropped).
    /// Not on a runtime thread: from async code, drop the announcement
    /// instead.
    pub fn close(mut self) {
        self.send(Command::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        self.send(Command::Stop);
    }
}

/// The engine's wake: one [`Command::Wake`] in the inbox at a time,
/// however often the engine calls it (the thread takes it before it
/// looks, so a change after that brings another).
struct Waker {
    wake: Wake,
    pending: Arc<AtomicBool>,
}

fn waker(commands: std_mpsc::Sender<Command>) -> Waker {
    let pending = Arc::new(AtomicBool::new(false));
    let flag = pending.clone();
    // A Sender is Sync (Rust 1.72): no lock needed.
    let wake: Wake = Arc::new(move || {
        if !flag.swap(true, Ordering::AcqRel) {
            let _ = commands.send(Command::Wake);
        }
    });
    Waker { wake, pending }
}

/// The announcement's thread: [`run`], a panic in it contained, and the
/// last state published whichever way it ended.
fn drive<E: Engine>(
    engine: E,
    listeners: Vec<Listener>,
    anyway: Option<AnywayKeys>,
    inbox: std_mpsc::Receiver<Command>,
    wake: Waker,
    publish: watch::Sender<AnnouncementState>,
) {
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(engine, &listeners, anyway, &inbox, &wake, &publish)
    }));
    let ended = match ran {
        Ok(ended) => ended,
        Err(payload) => AnnouncementEnd::Panicked(panic_text(payload.as_ref())),
    };
    publish.send_modify(|s| {
        s.services.clear();
        s.live = false;
        s.stopped = true;
        s.ended = Some(ended);
    });
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        String::from(*s)
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        String::from("a panic with no text")
    }
}

/// Waits for a command or the engine's wake (or the tick, when the
/// engine gives none or as a fallback), then looks at the names. Returns
/// why it ended, with the services withdrawn and the engine's clone
/// dropped (on a panic, as it unwinds).
fn run<E: Engine>(
    engine: E,
    listeners: &[Listener],
    mut anyway: Option<AnywayKeys>,
    inbox: &std_mpsc::Receiver<Command>,
    wake: &Waker,
    publish: &watch::Sender<AnnouncementState>,
) -> AnnouncementEnd {
    let mut announcer: Option<Announcer<E>> = None;
    // Keys that do not validate are not announced, and the state says why.
    let mut anyway_error = anyway.as_ref().and_then(|k| k.validate().err());
    if anyway_error.is_some() {
        anyway = None;
    }
    let ended = loop {
        // Probing or renaming with an engine that does not wake: look
        // every tick. Otherwise the engine's wake or a command comes
        // first, and the idle tick is a fallback.
        let wait = match &announcer {
            Some(a) if a.anyway_pending() || (!a.woken() && !a.settled()) => ANNOUNCE_TICK,
            _ => IDLE_TICK,
        };
        match inbox.recv_timeout(wait) {
            Ok(Command::Names { device, model }) => match &mut announcer {
                Some(a) => {
                    let model = model.unwrap_or_else(|| String::from(a.model_name()));
                    a.set_names(&device, &model);
                }
                None => {
                    let model = model.unwrap_or_default();
                    announcer = Some(Announcer::start_waking(
                        &engine,
                        &device,
                        &model,
                        listeners,
                        anyway.clone(),
                        Some(wake.wake.clone()),
                    ));
                }
            },
            Ok(Command::Anyway(keys)) => {
                let done = match &mut announcer {
                    Some(a) => a.set_anyway(keys.as_ref()).map(drop),
                    None => keys.as_ref().map_or(Ok(()), AnywayKeys::validate),
                };
                // The keys are taken only when the announcer took them.
                anyway_error = done.err();
                if done.is_ok() {
                    anyway = keys;
                }
            }
            Ok(Command::Wake) => wake.pending.store(false, Ordering::Release),
            Ok(Command::Stop) | Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                break AnnouncementEnd::Closed
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Err(e) = engine.check() {
            break AnnouncementEnd::Engine(e);
        }
        if let Some(a) = &mut announcer {
            a.poll();
            let now = AnnouncementState {
                device_name: String::from(a.device_name()),
                instance: Some(a.instance()),
                services: a.services(),
                skipped: a.skipped().to_vec(),
                live: a.is_live(),
                anyway_error,
                stopped: false,
                ended: None,
            };
            publish.send_if_modified(|s| {
                if *s == now {
                    false
                } else {
                    *s = now;
                    true
                }
            });
        }
    };
    // The goodbyes, then the engine's clone (perhaps the last: it may
    // block here, never on the caller's thread).
    drop(announcer);
    drop(engine);
    ended
}

// ---- DeviceBrowser --------------------------------------------------------

/// A browse for AES70 devices, async: a [`BlockingBrowser`] on a thread
/// of its own, its changes handed over through a channel of
/// [`BROWSE_QUEUE`] events (past it the thread waits, and the engine's
/// bounded queue holds the rest). Dropped, its thread stops (within
/// about 200 ms of the engine's time) and drops the engine's clone.
#[derive(Debug)]
pub struct DeviceBrowser {
    events: mpsc::Receiver<Result<DeviceEvent, EngineError>>,
    stop: Arc<AtomicBool>,
    ended: Option<EngineError>,
}

impl DeviceBrowser {
    /// Starts browsing. Returns at once; an engine that refuses is the
    /// first [`DeviceBrowser::next`]'s error.
    pub fn start<E: Engine>(engine: &E, options: BrowseOptions) -> DeviceBrowser {
        let (tx, events) = mpsc::channel(BROWSE_QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let engine = engine.clone();
        let stopping = stop.clone();
        let spawned = thread::Builder::new()
            .name("aes70-browse".into())
            .spawn(move || browse_thread(engine, options, tx, stopping));
        let ended = spawned.err().map(|e| spawn_error(&e));
        DeviceBrowser {
            events,
            stop,
            ended,
        }
    }

    /// The next change: a device found, updated or lost.
    ///
    /// # Errors
    ///
    /// The engine's error, [`EngineError::Stopped`] once it has stopped:
    /// for good, every later call too.
    pub async fn next(&mut self) -> Result<DeviceEvent, EngineError> {
        if let Some(e) = &self.ended {
            return Err(e.clone());
        }
        let got = self.events.recv().await;
        match got {
            Some(Ok(e)) => Ok(e),
            Some(Err(e)) => {
                self.ended = Some(e.clone());
                Err(e)
            }
            None => {
                self.ended = Some(EngineError::Stopped);
                Err(EngineError::Stopped)
            }
        }
    }
}

impl Drop for DeviceBrowser {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn browse_thread<E: Engine>(
    engine: E,
    options: BrowseOptions,
    tx: mpsc::Sender<Result<DeviceEvent, EngineError>>,
    stop: Arc<AtomicBool>,
) {
    let mut browser = match BlockingBrowser::start(&engine, options) {
        Ok(b) => b,
        Err(e) => {
            let _ = tx.blocking_send(Err(e));
            return;
        }
    };
    while !stop.load(Ordering::Relaxed) && !tx.is_closed() {
        match browser.next(BROWSE_SLICE) {
            Ok(Some(e)) => {
                if tx.blocking_send(Ok(e)).is_err() {
                    break;
                }
            }
            Ok(None) => {}
            Err(e) => {
                let _ = tx.blocking_send(Err(e));
                break;
            }
        }
    }
    // The browse stops first, then the engine's clone goes, here.
    drop(browser);
    drop(engine);
}

// ---- find -----------------------------------------------------------------

/// Finds the device named `instance`, as [`find_blocking`](super::find_blocking)
/// does, on a thread of its own: the caller's task only awaits. Dropping
/// the future ends the thread within about 100 ms of the engine's time.
///
/// # Errors
///
/// As [`find_blocking`](super::find_blocking); [`EngineError::Stopped`] (in
/// [`FindError::Engine`]) if the engine stops meanwhile.
pub async fn find<E: Engine>(
    engine: &E,
    instance: &str,
    options: &FindOptions,
) -> Result<Found, FindError> {
    let (tx, rx) = oneshot::channel();
    let engine = engine.clone();
    let instance = String::from(instance);
    let options = options.clone();
    let spawned = thread::Builder::new()
        .name("aes70-find".into())
        .spawn(move || {
            // Given up once the future is dropped (the receiver with it).
            let r = find_unless(&engine, &instance, &options, Some(&|| tx.is_closed()));
            drop(engine);
            if let Some(r) = r {
                let _ = tx.send(r);
            }
        });
    if let Err(e) = spawned {
        return Err(FindError::Engine(spawn_error(&e)));
    }
    rx.await
        .unwrap_or(Err(FindError::Engine(EngineError::Stopped)))
}

// ---- Connector ------------------------------------------------------------

/// One resolve: the host to keep to, and where the answer goes.
struct Request {
    host: Option<String>,
    reply: oneshot::Sender<Result<Candidate, FindError>>,
}

/// Finds a device by name again at each attempt to connect: nothing is
/// cached between attempts, so a device that moved is followed. With a
/// saved host ([`Connector::with_host`]) only that host's ways are taken
/// ([`DeviceRecord::pick_host`](crate::DeviceRecord::pick_host)), so
/// another host that comes to claim the name is never connected to.
///
/// Its finds run one at a time on a thread of its own, which owns the
/// engine's clone; [`Connector::resolve`] and [`Connector::connect`]
/// only await. Cloning shares the thread; it ends with the last clone.
///
/// ```no_run
/// # async fn run(engine: anyway_control_discovery::net::AnywayEngine) {
/// use anyway_control_discovery::net::Connector;
/// use anyway_control_net::controller::{mirror, MirrorOptions};
///
/// let connector = Connector::new(&engine, "Stage Left Amp").with_host("amp.local");
/// let handle = mirror(move || connector.connect(), MirrorOptions::default());
/// # drop(handle); }
/// ```
#[derive(Clone, Debug)]
pub struct Connector {
    requests: std_mpsc::SyncSender<Request>,
    instance: String,
    host: Option<String>,
}

impl Connector {
    /// A connector for the device named `instance`, with the find's
    /// default options.
    pub fn new<E: Engine>(engine: &E, instance: &str) -> Connector {
        Connector::with_options(engine, instance, FindOptions::default())
    }

    /// The device found before: its name and its host saved.
    pub fn from_found<E: Engine>(engine: &E, found: &Found) -> Connector {
        let options = FindOptions {
            host: Some(found.host.clone()),
            ..FindOptions::default()
        };
        Connector::with_options(engine, found.record.instance(), options)
    }

    /// With these find options (the saved host among them).
    pub fn with_options<E: Engine>(engine: &E, instance: &str, options: FindOptions) -> Connector {
        let (requests, inbox) = std_mpsc::sync_channel::<Request>(CONNECT_QUEUE);
        let engine = engine.clone();
        let name = String::from(instance);
        let host = options.host.clone();
        let mut o = options;
        // A thread that cannot start: `inbox` is dropped with the closure,
        // and every resolve fails as stopped.
        let _ = thread::Builder::new()
            .name("aes70-connect".into())
            .spawn(move || {
                for request in inbox {
                    o.host = request.host;
                    let reply = request.reply;
                    // Given up once the caller is: its future dropped.
                    let found = find_unless(&engine, &name, &o, Some(&|| reply.is_closed()));
                    if let Some(found) = found {
                        let _ = reply.send(found.map(|f| f.candidate));
                    }
                }
                drop(engine);
            });
        Connector {
            requests,
            instance: String::from(instance),
            host,
        }
    }

    /// The same device, only the ways of this host.
    pub fn with_host(self, host: &str) -> Connector {
        Connector {
            host: Some(String::from(host)),
            ..self
        }
    }

    /// The instance name looked for.
    pub fn instance(&self) -> &str {
        &self.instance
    }

    /// The saved host, if any.
    pub fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    /// Finds the device now, with a browse of its own, and returns the
    /// way to connect.
    ///
    /// # Errors
    ///
    /// As [`find`]; [`EngineError::Refused`] at once when
    /// four resolves already wait.
    pub fn resolve(
        &self,
    ) -> impl std::future::Future<Output = Result<Candidate, FindError>> + Send + 'static {
        let (reply, rx) = oneshot::channel();
        let sent = self.requests.try_send(Request {
            host: self.host.clone(),
            reply,
        });
        async move {
            match sent {
                Ok(()) => {}
                Err(std_mpsc::TrySendError::Full(_)) => {
                    return Err(FindError::Engine(EngineError::Refused(
                        "too many resolves waiting".into(),
                    )))
                }
                Err(std_mpsc::TrySendError::Disconnected(_)) => {
                    return Err(FindError::Engine(EngineError::Stopped))
                }
            }
            rx.await
                .unwrap_or(Err(FindError::Engine(EngineError::Stopped)))
        }
    }

    /// Finds the device now and connects to it over TCP (`TCP_NODELAY`
    /// on): the connect closure `anyway_control_net::controller::mirror` takes.
    ///
    /// # Errors
    ///
    /// The find's error as `io::ErrorKind::NotFound` (its text says
    /// which); `Unsupported` when the way chosen is WebSocket (connect it
    /// with `anyway_control_net`'s WebSocket client and the candidate's path, from
    /// [`Connector::resolve`]); else the connect's error.
    pub fn connect(
        &self,
    ) -> impl std::future::Future<Output = io::Result<TcpStream>> + Send + 'static {
        let resolving = self.resolve();
        async move {
            let way = resolving
                .await
                .map_err(|e| io::Error::new(io::ErrorKind::NotFound, e))?;
            if way.transport != Transport::Tcp {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    std::format!("the way found is {}, not TCP", way.transport),
                ));
            }
            let stream = TcpStream::connect((way.address, way.port)).await?;
            let _ = stream.set_nodelay(true);
            Ok(stream)
        }
    }
}
