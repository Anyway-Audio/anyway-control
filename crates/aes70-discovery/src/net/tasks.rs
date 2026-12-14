// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The async face: each type runs the blocking core on a thread of its
//! own, which owns the engine's clone, and talks to it over tokio's
//! channels. No call here blocks a runtime thread, and no engine clone is
//! dropped on one.
//!
//! Threads, not tasks: the engine's calls block (paradiso-dns answers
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
    find_blocking, BlockingBrowser, BrowseOptions, DeviceEvent, FindError, FindOptions, Found,
};
use super::engine::{Engine, EngineError};
use crate::{Candidate, Transport};

/// How often the announcement's thread looks at the names the engine
/// claims (real time): a rename of one service reaches its siblings
/// within about this.
pub const ANNOUNCE_TICK: Duration = Duration::from_millis(50);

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
    /// The thread has ended: every service withdrawn.
    pub stopped: bool,
}

pub(crate) enum Command {
    /// The device name, and the model name (`None`: kept).
    Names {
        device: String,
        model: Option<String>,
    },
    Stop,
}

/// A device announced, driving itself: one DNS-SD service per listener,
/// all under one instance name, renamed together after a conflict with
/// the device name kept, following the device name, withdrawn (goodbye)
/// when dropped. See [`Announcer`] for the rules: this type owns one on
/// a thread of its own, which looks at the engine's names every
/// [`ANNOUNCE_TICK`] and moves every service to the name a conflict
/// gave one of them. Nothing depends on the caller.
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
        let a = Announcement::start_unnamed(engine, listeners);
        a.set_names(device_name, model_name);
        a
    }

    /// As [`Announcement::start`], with nothing registered until the
    /// first names come ([`Announcement::set_names`]).
    pub(crate) fn start_unnamed<E: Engine>(engine: &E, listeners: &[Listener]) -> Announcement {
        let (commands, inbox) = std_mpsc::channel();
        let (publish, state) = watch::channel(AnnouncementState::default());
        let engine = engine.clone();
        let listeners = listeners.to_vec();
        let spawned = thread::Builder::new()
            .name("aes70-announce".into())
            .spawn(move || drive(engine, listeners, inbox, publish));
        // No thread: nothing is announced, and the state says stopped.
        let thread = spawned.ok();
        if thread.is_none() {
            let (publish, empty) = watch::channel(AnnouncementState {
                stopped: true,
                ..AnnouncementState::default()
            });
            drop(publish);
            return Announcement {
                commands,
                state: empty,
                thread: None,
            };
        }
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

/// The announcement's thread.
fn drive<E: Engine>(
    engine: E,
    listeners: Vec<Listener>,
    inbox: std_mpsc::Receiver<Command>,
    publish: watch::Sender<AnnouncementState>,
) {
    let mut announcer: Option<Announcer<E>> = None;
    loop {
        match inbox.recv_timeout(ANNOUNCE_TICK) {
            Ok(Command::Names { device, model }) => match &mut announcer {
                Some(a) => {
                    let model = model.unwrap_or_else(|| String::from(a.model_name()));
                    a.set_names(&device, &model);
                }
                None => {
                    let model = model.unwrap_or_default();
                    announcer = Some(Announcer::start(&engine, &device, &model, &listeners));
                }
            },
            Ok(Command::Stop) | Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Some(a) = &mut announcer {
            a.poll();
            let now = AnnouncementState {
                device_name: String::from(a.device_name()),
                instance: Some(a.instance()),
                services: a.services(),
                skipped: a.skipped().to_vec(),
                live: a.is_live(),
                stopped: false,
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
    }
    // The goodbyes, then the engine's clone (perhaps the last: it may
    // block here, never on the caller's thread).
    drop(announcer);
    drop(engine);
    publish.send_modify(|s| {
        s.services.clear();
        s.live = false;
        s.stopped = true;
    });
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

/// Finds the device named `instance`, as [`find_blocking`] does, on a
/// thread of its own: the caller's task only awaits.
///
/// # Errors
///
/// As [`find_blocking`]; [`EngineError::Stopped`] (in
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
            let r = find_blocking(&engine, &instance, &options);
            drop(engine);
            let _ = tx.send(r);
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
/// # async fn run(engine: aes70_discovery::net::ParadisoEngine) {
/// use aes70_discovery::net::Connector;
/// use aes70_net::controller::{mirror, MirrorOptions};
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
                    let found = find_blocking(&engine, &name, &o).map(|f| f.candidate);
                    let _ = request.reply.send(found);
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
    /// on): the connect closure `aes70_net::controller::mirror` takes.
    ///
    /// # Errors
    ///
    /// The find's error as `io::ErrorKind::NotFound` (its text says
    /// which); `Unsupported` when the way chosen is WebSocket (connect it
    /// with `aes70_net`'s WebSocket client and the candidate's path, from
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
