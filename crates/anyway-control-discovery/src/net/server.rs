// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Announcing an `anyway_control_net` device server (feature `server`): its bound
//! listeners, and its device name as it changes.
//!
//! The glue lives here, not in `anyway-control-net`: `anyway-control-net` is published and
//! this crate is not, and it already depends on nothing of this one, so
//! there is no cycle this way.

use std::string::String;
use std::time::Duration;
use std::vec::Vec;

use anyway_control_device::generated::OcaDeviceManager;
use anyway_control_device::Device;
use anyway_control_net::device::{DeviceHandle, ListenerKind, Server};
use tokio::sync::watch;

use super::announce::Listener;
use super::engine::Engine;
use super::tasks::{Announcement, AnnouncementState, Command};
use crate::AnywayKeys;

/// How [`announce_server`] runs.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServerAnnounceOptions {
    /// The WebSocket path of the server's web listener, as given in its
    /// `WebOptions::ws_path` (`Server::bound` does not say it). Default
    /// `None`: the root, `WebOptions`'s default.
    pub ws_path: Option<String>,
    /// How often the device name (`PROP_DEVICE_NAME`) and model name are
    /// read again. Default 1 s.
    pub name_poll: Duration,
    /// The Anyway keys to announce (A.2 of the device core), or `None`
    /// (the default). Change them later with `Announcement::set_anyway`.
    /// Keys that do not validate ([`AnywayKeys::validate`]) are not
    /// announced; `AnnouncementState::anyway_error` says why.
    pub anyway: Option<AnywayKeys>,
}

impl Default for ServerAnnounceOptions {
    fn default() -> ServerAnnounceOptions {
        ServerAnnounceOptions {
            ws_path: None,
            name_poll: Duration::from_secs(1),
            anyway: None,
        }
    }
}

/// The device's name and model name (the product's name), read in the
/// server's task.
fn names(device: &mut Device) -> (String, String) {
    let manager = device.device_manager();
    device.with(manager, |m, cx| {
        let name = m.get_device_name(cx).unwrap_or_default();
        let model = m.get_product(cx).map(|p| p.name).unwrap_or_default();
        (name, model)
    })
}

/// Waits until the announcement's thread has ended.
async fn ended(mut state: watch::Receiver<AnnouncementState>) {
    while state.changed().await.is_ok() {}
}

/// Announces the device that `server` serves: one service per listener
/// of `Server::bound` (TCP as `_oca._tcp`, the web listener as
/// `_ocaws._tcp` at `options.ws_path`; a private web listener not at all), under the device name read
/// through `device`, followed as it changes (read every
/// `options.name_poll`). Nothing is registered until the name is first
/// read, which waits until `Server::run` is being polled.
///
/// Returns at once. The announcement drives itself ([`Announcement`]);
/// dropped, its services are withdrawn and the task that reads the name
/// ends.
///
/// # Panics
///
/// Outside a tokio runtime, as `tokio::spawn` does.
pub fn announce_server<E: Engine>(
    engine: &E,
    server: &Server,
    device: &DeviceHandle,
    options: ServerAnnounceOptions,
) -> Announcement {
    let listeners: Vec<Listener> = server
        .bound()
        .iter()
        // A private web listener (a page's own) is not an AES70 transport.
        .filter(|b| !b.private)
        .filter_map(|b| match b.kind {
            ListenerKind::Tcp => Some(Listener::tcp(b.addr)),
            #[cfg(feature = "server-web")]
            ListenerKind::WebSocket => {
                Some(Listener::websocket(b.addr, options.ws_path.as_deref()))
            }
            // A kind this version does not know is not announced.
            _ => None,
        })
        .collect();
    let announcement = Announcement::start_unnamed(engine, &listeners, options.anyway.clone());
    let commands = announcement.commands();
    let state = announcement.watch();
    let device = device.clone();
    let poll = options.name_poll.max(Duration::from_millis(1));
    tokio::spawn(async move {
        let mut last: Option<(String, String)> = None;
        let gone = ended(state);
        tokio::pin!(gone);
        loop {
            let read = tokio::select! {
                read = device.with(names) => read,
                () = &mut gone => break,
            };
            // The server has stopped.
            let Some(read) = read else { break };
            if last.as_ref() != Some(&read) {
                let (device_name, model) = read.clone();
                let sent = commands.send(Command::Names {
                    device: device_name,
                    model: Some(model),
                });
                if sent.is_err() {
                    break;
                }
                last = Some(read);
            }
            tokio::select! {
                () = tokio::time::sleep(poll) => {}
                () = &mut gone => break,
            }
        }
    });
    announcement
}
