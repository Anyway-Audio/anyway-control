// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The TLS handshakes of a secure listener, run in the server's task under
//! bounds: how many, how many from one address, how long.

use super::trust::Channel;
use super::{channel, Security};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;

/// Handshakes at once on a listener, at most.
const MAX_HANDSHAKES: usize = 16;
/// Of those, from one address.
const MAX_PER_ADDRESS: usize = 4;
/// How long one may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

type Done = Option<(TlsStream<TcpStream>, Channel)>;

struct Slot {
    peer: SocketAddr,
    running: Pin<Box<dyn Future<Output = Done> + Send>>,
}

/// The connections of one listener not yet sessions, oldest first.
#[derive(Default)]
pub(crate) struct Handshakes(Vec<Slot>);

impl Handshakes {
    /// Starts the handshake of a connection just accepted. Past its
    /// address's bound it is dropped; with every place taken, the oldest
    /// connection of the address with the most of them is.
    pub(crate) fn offer(&mut self, stream: TcpStream, peer: SocketAddr, security: &Security) {
        let of = |a: IpAddr| self.0.iter().filter(|s| s.peer.ip() == a).count();
        if of(peer.ip()) >= MAX_PER_ADDRESS {
            return;
        }
        if self.0.len() >= MAX_HANDSHAKES {
            let most = self.0.iter().map(|s| of(s.peer.ip())).max().unwrap_or(0);
            if let Some(i) = self.0.iter().position(|s| of(s.peer.ip()) == most) {
                self.0.remove(i);
            }
        }
        let (config, local) = security.tls();
        let running = Box::pin(async move {
            let accept = TlsAcceptor::from(config).accept(stream);
            let tls = timeout(HANDSHAKE_TIMEOUT, accept).await.ok()?.ok()?;
            let channel = channel(local, tls.get_ref().1)?;
            Some((tls, channel))
        });
        self.0.push(Slot { peer, running });
    }

    /// Polls every handshake, giving each finished one to `done`. Whether
    /// any ended.
    pub(crate) fn poll(
        &mut self,
        cx: &mut Context<'_>,
        mut done: impl FnMut(TlsStream<TcpStream>, SocketAddr, Channel),
    ) -> bool {
        let before = self.0.len();
        self.0
            .retain_mut(|slot| match slot.running.as_mut().poll(cx) {
                Poll::Pending => true,
                Poll::Ready(ended) => {
                    if let Some((stream, channel)) = ended {
                        done(stream, slot.peer, channel);
                    }
                    false
                }
            });
        self.0.len() < before
    }
}
