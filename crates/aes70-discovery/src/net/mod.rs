// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The network side (feature `net`): announcing a device, browsing for
//! devices, finding one by name, and a connector that finds it again at
//! each attempt. IPv4 only.
//!
//! Everything here runs on an [`Engine`], a small trait over an mDNS
//! responder and browser. The real one is [`ParadisoEngine`], over the
//! socket driver of `paradiso-dns`; a test can implement the trait with
//! simulated time and no sockets.
//!
//! * [`Announcement`]: one DNS-SD service per [`Listener`], with the TXT
//!   record of [`Txt::for_service`](crate::Txt::for_service), on the
//!   listener's interface only when it is bound to one address; renamed
//!   by [`numbered_instance`](crate::numbered_instance) on a conflict,
//!   the device name kept; following the device name; goodbye on drop.
//! * [`DeviceBrowser`]: the engine's services merged into a bounded
//!   [`DeviceTable`](crate::DeviceTable), reported as found, updated and
//!   lost.
//! * [`find`]: one device by name, or [`FindError::Ambiguous`] listing
//!   every host claiming it.
//! * [`Connector`]: [`find`] again at every attempt, with the saved host.

mod announce;
mod browse;
mod engine;
mod paradiso;
#[cfg(feature = "server")]
mod server;
mod tasks;

pub use announce::{AnnouncedService, Announcer, Listener, Renamed, SkipReason, Skipped};
pub use browse::{
    find_blocking, BlockingBrowser, BrowseOptions, DeviceEvent, FindError, FindOptions, Found,
};
pub use engine::{
    Engine, EngineBrowse, EngineError, EngineEvent, EngineRegistration, Interface, Resolved,
    ServiceAd, Wake,
};
pub use paradiso::{ParadisoBrowse, ParadisoEngine, ParadisoRegistration};
/// The `paradiso-dns` crate, for its `driver::MdnsConfig` and the other
/// types [`ParadisoEngine`] is started with. Pinned at an exact alpha
/// version: its API changes with it.
pub use paradiso_dns;
#[cfg(feature = "server")]
pub use server::{announce_server, ServerAnnounceOptions};
pub use tasks::{
    find, Announcement, AnnouncementEnd, AnnouncementState, Connector, DeviceBrowser,
    ANNOUNCE_TICK, BROWSE_QUEUE, IDLE_TICK,
};
