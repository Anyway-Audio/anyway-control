// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the commands do.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyway_control_nmos::controller::connect::{
    self, manifest_call, transport_fit, AsHeld, Call, CallId, Item, Now, Reply, Shown, Side,
    Target, TransportFit, View, When,
};
use anyway_control_nmos::controller::link::PeerFilter as Admits;
use anyway_control_nmos::controller::mirror::{Change, Config, Failure, Freshness};
use anyway_control_nmos::controller::sources::{Limits, Sources, Standing};
use anyway_control_nmos::controller::take::{Entry, Silent, Take};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::{TaiTime, Uuid};
use anyway_control_nmos_net::controller::browse::{self, Look};
use anyway_control_nmos_net::controller::client::Network;
use anyway_control_nmos_net::controller::reader::Reader;
use anyway_control_nmos_net::controller::taker::{carry_out, Live};
use anyway_control_nmos_net::controller::transport::{HttpCall, HttpEnd, Transport};
use anyway_control_nmos_net::peer::PeerFilter;
use anyway_control_nmos_net::tai_now;
use anyway_dns::driver::{InterfaceChoice, Mdns};
use anyway_dns::text::shown as plain;
use anyway_http::client::Client;
use serde::Deserialize;
use tokio::time::Instant;

use crate::Args;

pub const HELP: &str = "\
Commands (a receiver or sender by its ID, its label, or \"device/label\"; quote
one with spaces):
  list                      the registries, senders and receivers
  watch [SECONDS]           what changes, until Ctrl-C
  connect RECEIVER SENDER   connect one now
  disconnect RECEIVER       take it off now
  hold RECEIVER SENDER      keep a change here; nothing is sent
  hold RECEIVER off         the same, to take it off
  held                      the changes held
  release RECEIVER|all      let go of them, unsent
  take now                  send all that is held; each as soon as it can be
  take SECONDS              the same, to switch together that long from now, by
                            the devices' own PTP clocks. There is no default:
                            it must be longer than the slowest device needs
  undo                      put back what the last take or connect changed, but
                            for what somebody else has changed since
  quit";

/// How long no more Nodes must have been found for a list to be whole.
const NO_MORE_NODES: Duration = Duration::from_secs(2);
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// Whether an address may be called, looked up once in a second: a list
/// asks for the same few a thousand times.
struct Allowed {
    filter: PeerFilter,
    this_machine: bool,
    known: Mutex<(Instant, HashMap<IpAddr, bool>)>,
}

impl Allowed {
    fn admits(&self, ip: IpAddr) -> bool {
        if ip.is_loopback() && !self.this_machine {
            return false;
        }
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if known.0.elapsed() > Duration::from_secs(1) || known.1.len() > 10_000 {
            *known = (Instant::now(), HashMap::new());
        }
        let filter = &self.filter;
        *known.1.entry(ip).or_insert_with(|| filter.admits(ip))
    }
}

pub struct Session {
    net: Arc<Network>,
    reader: Reader,
    look: Option<Look>,
    peers: Arc<dyn Admits + Send + Sync>,
    wait: Duration,
    start: Instant,
    held: Vec<(Entry, String)>,
    last: Option<Take>,
    silent: Silent,
}

impl Session {
    pub fn start(args: &Args, wait: Duration) -> Result<Session, String> {
        let allowed = Arc::new(Allowed {
            filter: PeerFilter {
                local_subnets: !args.no_local_subnets,
                allow: args.allow.clone(),
            },
            this_machine: args.this_machine,
            known: Mutex::new((Instant::now(), HashMap::new())),
        });
        let mut client = {
            let allowed = Arc::clone(&allowed);
            Client::new(move |to| allowed.admits(to.ip()))
        };
        if args.this_machine {
            client = client.with_loopback().with_own_addresses();
        }
        let net = Arc::new(Network::new(client));
        let seed = u64::from(std::process::id()) ^ tai_now().secs();
        let reader = Reader::start(net.clone(), Config::default(), Limits::default(), seed);
        let mut look = None;
        if args.registry.is_empty() {
            let mut config = browse::config();
            if let Some(interface) = args.interface {
                config.interfaces = InterfaceChoice::Addresses(vec![interface]);
            }
            let mdns = Mdns::start(config).map_err(|e| format!("multicast DNS: {e}"))?;
            let allowed = Arc::clone(&allowed);
            let admits: browse::Admits = Arc::new(move |to: SocketAddr| allowed.admits(to.ip()));
            look = Some(Look::start(&mdns, reader.clone(), admits).map_err(|e| e.to_string())?);
        } else {
            let named = args.registry.iter().zip(0..);
            let named: Vec<_> = named
                .map(
                    |(addr, place)| anyway_control_nmos::controller::sources::Found {
                        addr: *addr,
                        priority: place,
                        not_used: None,
                        named: true,
                    },
                )
                .collect();
            reader.set_registries(&named);
        }
        Ok(Session {
            net,
            reader,
            look,
            peers: Arc::new(move |ip: IpAddr| allowed.admits(ip)),
            wait,
            start: Instant::now(),
            held: Vec::new(),
            last: None,
            silent: Silent::new(),
        })
    }

    pub fn end(&self) {
        if !self.held.is_empty() {
            println!("{} held, not sent", self.held.len());
        }
    }

    /// Does a command. `false`: something of it was not done.
    pub async fn act(&mut self, words: &[String]) -> Result<bool, String> {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["list"] => {
                self.ready().await?;
                self.list();
                Ok(true)
            }
            ["watch"] => self.watch(None).await,
            ["watch", secs] => {
                let secs = secs.parse().map_err(|_| "watch how many seconds?")?;
                self.watch(Some(Duration::from_secs(secs))).await
            }
            ["hold", receiver, "off"] => self.hold(receiver, None).await.map(|()| true),
            ["hold", receiver, sender] => self.hold(receiver, Some(sender)).await.map(|()| true),
            ["held"] => {
                for (_, words) in &self.held {
                    println!("held: {words}");
                }
                println!("{} held", self.held.len());
                Ok(true)
            }
            ["release", "all"] => {
                self.held.clear();
                println!("0 held");
                Ok(true)
            }
            ["release", receiver] => {
                let target = self.find(Side::Receiver, receiver)?;
                let before = self.held.len();
                self.held.retain(|(e, _)| e.item.id != target);
                if self.held.len() == before {
                    return Err("that one is not held".into());
                }
                println!("{} held", self.held.len());
                Ok(true)
            }
            ["take", "now"] => self.take_held(None).await,
            ["take", secs] => {
                let lead: f64 = secs
                    .parse()
                    .map_err(|_| "take now, or in how many seconds?")?;
                let lead = Duration::try_from_secs_f64(lead)
                    .ok()
                    .filter(|l| !l.is_zero() && *l <= Duration::from_secs(3_600))
                    .ok_or("take in more than 0 and at most 3600 seconds")?;
                self.take_held(Some(lead)).await
            }
            ["connect", receiver, sender] => self.one(receiver, Some(sender)).await,
            ["disconnect", receiver] => self.one(receiver, None).await,
            ["undo"] => self.undo().await,
            ["help"] => {
                println!("{HELP}");
                Ok(true)
            }
            _ => Err(format!("no such command: {}\n{HELP}", words.join(" "))),
        }
    }

    // ---- The list. ----

    /// Waits until everything that is read has been read whole.
    async fn ready(&self) -> Result<(), String> {
        let mut changed = self.reader.changed();
        let is_ready = || {
            self.reader.with(|s| {
                let mut all = s.mirrors().peekable();
                all.peek().is_some()
                    && s.mirrors()
                        .all(|m| !matches!(m.freshness(), Freshness::Syncing))
            })
        };
        // Where Nodes are read themselves nobody says how many there are:
        // until no more were found for a while.
        let nodes = || {
            let n = self.reader.with(|s| s.mirrors().count());
            (self.reader.wants_nodes() && self.look.is_some()).then_some(n)
        };
        let wait = async {
            let (mut found, mut since) = (nodes(), Instant::now());
            loop {
                if nodes() != found {
                    (found, since) = (nodes(), Instant::now());
                }
                if is_ready() && (found.is_none() || since.elapsed() >= NO_MORE_NODES) {
                    return;
                }
                // (Whether time or a change ends this wait is all one.)
                let _ = tokio::time::timeout(LOOK_AGAIN, changed.changed()).await;
            }
        };
        if tokio::time::timeout(self.wait, wait).await.is_ok() {
            return Ok(());
        }
        let any = self.reader.with(|s| s.mirrors().next().is_some());
        Err(if any {
            format!("nothing was read whole in {} s", self.wait.as_secs())
        } else {
            format!(
                "no registry and no Node was found in {} s; name one with --registry",
                self.wait.as_secs()
            )
        })
    }

    fn registry_words(&self, addr: SocketAddr) -> String {
        let label = self.look.as_ref().and_then(|l| l.label(addr));
        match label {
            Some(label) => format!("\"{label}\" at {addr}"),
            None => addr.to_string(),
        }
    }

    fn list(&self) {
        let registries: Vec<_> = self.reader.with(|s| s.registries().collect());
        for (found, standing) in &registries {
            let standing = match standing {
                Standing::Read(Freshness::Live) => "read, live".to_string(),
                Standing::Read(Freshness::Syncing) => "being read".to_string(),
                Standing::Read(Freshness::Stale { .. }) => {
                    "out of reach; what it had is not confirmed".to_string()
                }
                Standing::StandingBy => "standing by".to_string(),
                Standing::NotUsed(why) => format!("not used ({why:?})"),
            };
            println!("registry {}: {standing}", self.registry_words(found.addr));
        }
        if let Some(look) = &self.look {
            for other in look.others_like_it() {
                println!(
                    "note: {} has the same priority; devices may be split between the two. Name both with --registry",
                    self.registry_words(other)
                );
            }
            if look.nodes_not_usable() > 0 {
                let n = look.nodes_not_usable();
                println!("note: {n} nodes cannot be read (HTTPS only, no v1.3, or a sign-in)");
            }
        }
        if let Some(words) = self.taken_over() {
            println!("{words}");
        }
        if registries.is_empty() {
            let n = self.reader.with(|s| s.mirrors().count());
            println!("no registry: {n} nodes read themselves");
        }
        self.reader.with(|s| {
            for (id, seen) in s.iter(Kind::Sender) {
                let shown = Shown::of(s, id, &*self.peers);
                let name = shown.map_or_else(|| label(&seen.entry.label), |s| s.to_string());
                println!("sender {id} {name}{}", doubt(seen.doubt()));
            }
            for (id, seen) in s.iter(Kind::Receiver) {
                let (name, why) = match Target::of(s, Side::Receiver, id, &*self.peers) {
                    Ok(t) => (t.to_string(), String::new()),
                    Err(e) => (label(&seen.entry.label), format!(" ({e})")),
                };
                let plays = plays(s, &seen.entry.text);
                println!("receiver {id} {name}: {plays}{why}{}", doubt(seen.doubt()));
            }
        });
    }

    /// The Sender or Receiver that a person means: one, or none.
    fn find(&self, side: Side, what: &str) -> Result<Uuid, String> {
        let (kind, name) = match side {
            Side::Sender => (Kind::Sender, "sender"),
            Side::Receiver => (Kind::Receiver, "receiver"),
        };
        self.reader.with(|s| {
            if let Ok(id) = what.parse::<Uuid>() {
                let held = s.get(kind, id).map(|_| id);
                return held.ok_or_else(|| format!("no {name} has the ID {id}"));
            }
            let is = |id: Uuid, own: &str| {
                own == what || {
                    // "device/label".
                    let device = match side {
                        Side::Sender => Shown::of(s, id, &*self.peers).map(|s| s.device_label),
                        Side::Receiver => Target::of(s, side, id, &*self.peers)
                            .ok()
                            .map(|t| t.device_label),
                    };
                    device.is_some_and(|d| format!("{d}/{own}") == what)
                }
            };
            let all = s.iter(kind).filter(|(id, e)| is(*id, &e.entry.label));
            let found: Vec<Uuid> = all.map(|(id, _)| id).collect();
            match found.as_slice() {
                [] => Err(format!("no {name} is called \"{}\"", plain(what))),
                [one] => Ok(*one),
                many => {
                    let few: Vec<String> = many.iter().take(8).map(Uuid::to_string).collect();
                    Err(format!(
                        "{} {name}s are called \"{}\": give an ID: {}",
                        many.len(),
                        plain(what),
                        few.join(", ")
                    ))
                }
            }
        })
    }

    async fn watch(&self, secs: Option<Duration>) -> Result<bool, String> {
        self.ready().await?;
        self.list();
        self.reader.take_events();
        let mut changed = self.reader.changed();
        let mut before = self.standings();
        let mut taken_over = self.taken_over();
        let until = secs.map(|s| Instant::now() + s);
        loop {
            let over = async {
                match until {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                told = changed.changed() => if told.is_err() { return Ok(true) },
                () = over => return Ok(true),
            }
            let now = self.standings();
            if now != before {
                for line in now.iter().filter(|l| !before.contains(l)) {
                    println!("{line}");
                }
                before = now;
            }
            let words = self.taken_over();
            if words != taken_over {
                if let Some(words) = &words {
                    println!("{words}");
                }
                taken_over = words;
            }
            let events = self.reader.take_events();
            if events.overflowed {
                println!("many changes; the list again:");
                self.list();
            }
            for (kind, id, change) in events.changes {
                let what = match change {
                    Change::Added => "new",
                    Change::Changed => "changed",
                    Change::Removed => "gone",
                };
                let words = self.reader.with(|s| {
                    s.get(kind, id).map(|e| {
                        let plays = match kind {
                            Kind::Receiver => format!(": {}", plays(s, &e.entry.text)),
                            _ => String::new(),
                        };
                        format!(" {}{plays}{}", label(&e.entry.label), doubt(e.doubt()))
                    })
                });
                let kind = format!("{kind:?}").to_lowercase();
                println!("{what}: {kind} {id}{}", words.unwrap_or_default());
            }
        }
    }

    /// What to say when a registry that was found has taken over, and not
    /// all that was there is in it.
    fn taken_over(&self) -> Option<String> {
        let (reading, missing) = self.reader.with(|s| (s.reading(), s.not_in_it()));
        let reading = reading.filter(|_| missing > 0)?;
        let devices = if missing == 1 { "device" } else { "devices" };
        let are = if missing == 1 { "is" } else { "are" };
        Some(format!(
            "Now reading {}. {missing} {devices} seen before {are} not in it. \
             To read one registry always, name it: --registry ADDRESS:PORT",
            self.registry_words(reading.addr)
        ))
    }

    fn standings(&self) -> Vec<String> {
        let all: Vec<_> = self.reader.with(|s| s.registries().collect());
        all.iter()
            .map(|(f, standing)| {
                let words = match standing {
                    Standing::Read(Freshness::Stale { .. }) => "out of reach".to_string(),
                    other => format!("{other:?}"),
                };
                format!("registry {}: {words}", self.registry_words(f.addr))
            })
            .collect()
    }

    // ---- Changes. ----

    async fn call(&self, call: Call) -> Reply {
        let call = HttpCall {
            addr: call.addr,
            method: call.method,
            target: call.target,
            body: call.body,
            limit: call.limit,
            timeout: call.timeout,
        };
        match self.net.http(call, Arc::new(|| ())).await {
            HttpEnd::Answer(head, body) => Reply::Answer {
                status: head.status,
                body,
            },
            HttpEnd::TooLarge(_) => Reply::Failed(Failure::TooLarge),
            HttpEnd::Failed(f) => Reply::Failed(f),
        }
    }

    /// The change that a person asks for, with all that they saw of it: the
    /// Receiver and what is active on it, the Sender and its stream.
    async fn change(
        &self,
        receiver: &str,
        sender: Option<&str>,
    ) -> Result<(Entry, String), String> {
        self.ready().await?;
        let id = self.find(Side::Receiver, receiver)?;
        let of = |s: &Sources| Target::of(s, Side::Receiver, id, &*self.peers);
        let target = self.reader.with(of).map_err(|e| e.to_string())?;
        if let Some(why) = target.doubt {
            return Err(format!("{target}: {why}"));
        }
        let config = connect::Config::default();
        let active = connect::read(
            &target.control,
            Side::Receiver,
            id,
            View::Active,
            CallId(0),
            &config,
        );
        let active: serde_json::Value = connect::read_as(&self.call(active).await)
            .map_err(|e| format!("{target}: its active settings: {e}"))?;
        let (item, words) = match sender {
            None => {
                let item = Item::receiver(id, &connect::disconnect_patch());
                (item, format!("{target} off"))
            }
            Some(sender) => {
                let sender = self.find(Side::Sender, sender)?;
                let of = |s: &Sources| Shown::of(s, sender, &*self.peers);
                let shown = self.reader.with(of).ok_or("the sender cannot be read")?;
                if let Some(why) = shown.doubt {
                    return Err(format!("{shown}: {why}"));
                }
                let link = shown.manifest.as_ref();
                let link = link.ok_or(format!("{shown} has no transport file to read"))?;
                let file = match self.call(manifest_call(link, CallId(0), &config)).await {
                    Reply::Answer { status: 200, body } => {
                        String::from_utf8(body).map_err(|_| "its transport file is no text")?
                    }
                    Reply::Answer { status, .. } => {
                        return Err(format!("{shown}: its transport file: status {status}"));
                    }
                    Reply::Failed(f) => {
                        return Err(format!("{shown}: its transport file: no answer ({f})"));
                    }
                };
                if self.fit(sender, id) == TransportFit::No {
                    println!("note: {target} does not take the transport of {shown}");
                }
                let words = format!("{target} from {shown}");
                (Item::connect(id, shown, &file), words)
            }
        };
        let entry = Entry {
            control: target.control.clone(),
            side: Side::Receiver,
            item: item.on(target).held(&active.to_string()),
        };
        Ok((entry, words))
    }

    fn fit(&self, sender: Uuid, receiver: Uuid) -> TransportFit {
        #[derive(Deserialize)]
        struct Of {
            transport: String,
        }
        self.reader.with(|s| {
            let of = |kind, id| {
                let text = &s.get(kind, id)?.entry.text;
                Some(serde_json::from_str::<Of>(text).ok()?.transport)
            };
            match (of(Kind::Sender, sender), of(Kind::Receiver, receiver)) {
                (Some(s), Some(r)) => transport_fit(&s, &r),
                _ => TransportFit::Unknown,
            }
        })
    }

    async fn hold(&mut self, receiver: &str, sender: Option<&str>) -> Result<(), String> {
        let (entry, words) = self.change(receiver, sender).await?;
        // One change for a Receiver: the last one asked for.
        self.held.retain(|(e, _)| e.item.id != entry.item.id);
        println!("held: {words}");
        self.held.push((entry, words));
        println!("{} held, nothing sent", self.held.len());
        Ok(())
    }

    async fn one(&mut self, receiver: &str, sender: Option<&str>) -> Result<bool, String> {
        let (entry, _) = self.change(receiver, sender).await?;
        let age = self.reader.age();
        self.take(vec![entry], When::Now, age).await
    }

    async fn take_held(&mut self, lead: Option<Duration>) -> Result<bool, String> {
        if self.held.is_empty() {
            return Err("nothing is held".into());
        }
        let when = match lead {
            None => When::Now,
            Some(lead) => When::At {
                tai: tai_now()
                    .checked_add(TaiTime::from_duration(lead))
                    .ok_or("the clock is out of range")?,
                due: self.start.elapsed() + lead,
            },
        };
        let entries = self.held.iter().map(|(e, _)| e.clone()).collect();
        let age = self.reader.age();
        let done = self.take(entries, when, age).await?;
        // Sent, or over: what was not done is said, and held no more.
        self.held.clear();
        Ok(done)
    }

    async fn take(
        &mut self,
        entries: Vec<Entry>,
        when: When,
        age: Option<Duration>,
    ) -> Result<bool, String> {
        let done = self.carry(entries, when, age).await?;
        self.last = Some(done.0);
        Ok(done.1)
    }

    async fn carry(
        &mut self,
        entries: Vec<Entry>,
        when: When,
        age: Option<Duration>,
    ) -> Result<(Take, bool), String> {
        let names: HashMap<Uuid, String> = {
            let live = self.live();
            let ids = entries.iter().map(|e| (e.side, e.item.id));
            ids.filter_map(|(side, id)| Some((id, live.target(side, id)?.to_string())))
                .collect()
        };
        let live = self.live();
        let take = Take::new(entries, when, age, &connect::Config::default(), &live)
            .map_err(|e| e.to_string())?;
        let now = self.start.elapsed();
        let take = take.silent_last(&|ip| {
            self.silent.contains(now, ip) || self.reader.with(|s| s.is_silent(ip))
        });
        let take = carry_out(self.net.clone(), take, self.start, live, |_| ()).await;
        self.silent.learn(self.start.elapsed(), &take);
        let report = take.report();
        println!("{report}");
        for line in &report.not_done {
            if let Some(name) = names.get(&line.id) {
                println!("  ({} is {name})", line.id);
            }
        }
        Ok((take, report.all_done()))
    }

    fn live(&self) -> Live {
        Live {
            reader: self.reader.clone(),
            peers: Arc::clone(&self.peers),
        }
    }

    async fn undo(&mut self) -> Result<bool, String> {
        let last = self.last.take().ok_or("nothing to undo")?;
        let undo = last.undo();
        let mut good = true;
        for (_, _, id) in &undo.left {
            println!("left as it is, somebody else has changed it: {id}");
            good = false;
        }
        for (_, _, id) in &undo.unread {
            println!("not known what it shows; look at it, nothing was put back: {id}");
            good = false;
        }
        if !undo.pending.is_empty() {
            good &= self.carry(undo.pending, When::Cancel, None).await?.1;
        }
        if undo.entries.is_empty() {
            println!("nothing to put back");
            return Ok(good);
        }
        Ok(good & self.carry(undo.entries, When::Now, None).await?.1)
    }
}

fn label(text: &str) -> String {
    format!("\"{}\"", plain(text))
}

fn doubt(why: Option<impl std::fmt::Display>) -> String {
    why.map(|w| format!(" (not confirmed: {w})"))
        .unwrap_or_default()
}

/// What a Receiver plays by the word of its registry.
fn plays(s: &Sources, receiver: &str) -> String {
    #[derive(Deserialize)]
    struct Receiver {
        subscription: Subscription,
    }
    #[derive(Deserialize)]
    struct Subscription {
        sender_id: Option<Uuid>,
        #[serde(default)]
        active: bool,
    }
    match serde_json::from_str::<Receiver>(receiver) {
        Err(_) => "unknown".into(),
        Ok(r) if !r.subscription.active => "off".into(),
        Ok(r) => match r.subscription.sender_id {
            None => "a stream with no sender named".into(),
            Some(id) => {
                let everybody = |_: IpAddr| true;
                let held = AsHeld {
                    held: s,
                    peers: &everybody,
                };
                held.sender(id)
                    .map_or(format!("sender {id}, in no list"), |s| format!("{s}"))
            }
        },
    }
}
