// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A request handler on a TCP listener: what a Node serves its Node API and
//! Connection API with (`anyway_control_nmos::api::Api`), under the same
//! bounds as every listener here.
//!
//! The handler is the program's: it is given each request whole and
//! answers it. It is run off the runtime's threads
//! (`tokio::task::spawn_blocking`), because a Connection API's face may
//! write a file. The checks of `anyway_control_nmos::guard` (Origin, Host,
//! Content-Type) are the handler's, as `Api::handle` makes them; this
//! module adds the peer filter and the bounds.

use std::net::SocketAddr;
use std::sync::Arc;

use anyway_control_nmos::api::HttpResponse;
use tokio::net::{TcpListener, TcpStream};

use crate::http::{self, ReadError, Request};
use crate::listener::{accept, Limits, Refused, Seat};
use crate::peer::PeerFilter;

/// How the listener is run.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Options {
    /// The peers answered.
    pub peers: PeerFilter,
    /// The most connections at once. When all are taken, a newcomer may
    /// be given the place of the connection that has waited longest for
    /// a request (see [`crate::listener`]).
    pub max_connections: usize,
    /// The most connections at once from one address.
    pub max_per_peer: usize,
}

impl Default for Options {
    /// A node has few callers: 8 connections, 4 from one address.
    fn default() -> Options {
        Options {
            peers: PeerFilter::default(),
            max_connections: 8,
            max_per_peer: 4,
        }
    }
}

/// Answers one request from a peer.
pub type Handler = Arc<dyn Fn(&Request, SocketAddr) -> HttpResponse + Send + Sync>;

/// Serves `handler` on `listener` until the future is dropped. Returns the
/// count of what the listener's rules refused (peers, caps, requests that
/// could not be read) and the future.
pub fn serve(
    listener: TcpListener,
    options: Options,
    handler: Handler,
) -> (Refused, impl std::future::Future<Output = ()>) {
    let refused = Refused::default();
    let limits = Limits {
        peers: options.peers,
        max_connections: options.max_connections,
        max_per_peer: options.max_per_peer,
    };
    let counted = refused.clone();
    let run = accept(
        listener,
        limits,
        refused.clone(),
        move |stream, peer, seat| connection(stream, peer, seat, handler.clone(), counted.clone()),
    );
    (refused, run)
}

async fn connection(
    stream: TcpStream,
    peer: SocketAddr,
    seat: Seat,
    handler: Handler,
    refused: Refused,
) {
    // In pieces: see `http::Pieces` (Windows takes a write whole).
    let mut stream = http::Pieces::new(stream);
    let mut carry = Vec::new();
    loop {
        // Waiting for a request: the place may be wanted for another
        // (see `listener`), and then the connection closes.
        seat.idle();
        let read = tokio::select! {
            biased;
            read = http::read_request(&mut stream, &mut carry) => read,
            () = seat.wanted() => return,
        };
        seat.busy();
        let request = match read {
            Ok(r) => r,
            Err(ReadError::Closed) => return,
            Err(ReadError::Refused(status)) => {
                refused.add();
                let _ = http::write_all(&mut stream, &http::refusal(status)).await;
                return;
            }
        };
        // No WebSocket is served here.
        let close = request.close;
        let handler = handler.clone();
        let work = tokio::task::spawn_blocking(move || handler(&request, peer));
        let bytes = match work.await {
            Ok(answer) => http::encode(&answer, close),
            // The handler panicked: said, and the connection closed.
            Err(_) => {
                let _ = http::write_all(&mut stream, &http::refusal(500)).await;
                return;
            }
        };
        if !http::write_all(&mut stream, &bytes).await || close {
            return;
        }
    }
}
