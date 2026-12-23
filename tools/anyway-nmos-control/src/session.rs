// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the commands do.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::IsTerminal;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyway_control_nmos::controller::connect::{
    self, manifest_call, transport_fit, AsHeld, Call, CallId, Control, Difference, Item, Now,
    Outcome, Reply, Saved, SavedNow, Shown, Side, Stage, Target, TransportFit, View, When,
};
use anyway_control_nmos::controller::link::{At, PeerFilter as Admits, Via};
use anyway_control_nmos::controller::mirror::{Change, Config, Failure, Freshness};
use anyway_control_nmos::controller::registries::{is_private, Way};
use anyway_control_nmos::controller::sources::{Found, Limits, NotUsed, Sources, Standing};
use anyway_control_nmos::controller::take::{Entry, Line, Report, Silent, Take};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::{TaiTime, Uuid};
use anyway_control_nmos_net::controller::browse::{
    self, Choices, Dns, Door, LetIn, Look, TakenForOne,
};
use anyway_control_nmos_net::controller::client::Network;
use anyway_control_nmos_net::controller::order::{Ordered, Place};
use anyway_control_nmos_net::controller::reader::Reader;
use anyway_control_nmos_net::controller::taker::{carry_out_until, Live};
use anyway_control_nmos_net::controller::transport::{HttpCall, HttpEnd, Transport};
use anyway_control_nmos_net::peer::{canonical, PeerFilter, Prefix};
use anyway_control_nmos_net::tai_now;
use anyway_dns::driver::{DnsBrowseConfig, InterfaceChoice, Mdns};
use anyway_dns::text::shown as plain;
use anyway_http::client::Client;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader, Lines, Stdin};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::journal::{self, Journal};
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
  allow PREFIX              call devices in this prefix too (10.2.3.0/24)
  use ADDRESS:PORT [CARD]   the registry there is the one that was found before
                            the link to it was lost; of several at that address
                            the one on this network card
  undo                      put back what the last take or connect changed, or
                            cancel it if its time has not come; not what
                            somebody else has changed since. In a new run of the
                            program it names the take first, and asks
  undo yes                  the same, without asking
  quit
Ctrl-C stops a take: what is not due yet is cancelled on every device, and it
says for each whether that arrived. A second one ends the program at once.";

/// How long no more Nodes must have been found for a list to be whole.
const NO_MORE_NODES: Duration = Duration::from_secs(2);
/// How long after the start a search has had its time: the DNS servers, then
/// multicast, and what is waited for a second one at the same address.
const SEARCHED: Duration = Duration::from_secs(6);
/// Said where nothing is read because a person has to choose first.
const CHOOSE: &str = "nothing is read before you choose: list says what";
/// How long a registry that has never answered is asked again before it is
/// said to be out of reach.
const ASKED_AGAIN: Duration = Duration::from_secs(4);
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// Whom this program calls.
struct Allowed {
    /// The person's rules, and what they said a moment ago (they look at the
    /// interfaces, and a list asks for every device). One lock for both.
    rules: Ordered<Rules>,
    /// What was found, here or before this computer was moved.
    door: Door,
    this_machine: bool,
    /// `--no-local-subnets`: the `--allow` prefixes and the registries of
    /// `--registry`, and nothing else.
    by_hand_only: bool,
    /// The registries of `--registry`: a person's word, wherever they are.
    named: Vec<IpAddr>,
}

struct Rules {
    filter: PeerFilter,
    since: Instant,
    known: HashMap<IpAddr, bool>,
}

impl Allowed {
    fn admits(&self, ip: IpAddr) -> bool {
        if ip.is_loopback() && !self.this_machine {
            return false;
        }
        let mut rules = self.rules.lock();
        if rules.since.elapsed() > Duration::from_secs(1) || rules.known.len() > 10_000 {
            (rules.since, rules.known) = (Instant::now(), HashMap::new());
        }
        if let Some(known) = rules.known.get(&ip) {
            return *known;
        }
        let admits = rules.filter.admits(ip);
        rules.known.insert(ip, admits);
        admits
    }

    /// A device. (Which way it is called, and whether the network it was found
    /// in is still there, is the Door's.)
    fn admits_device(&self, ip: IpAddr) -> bool {
        self.admits(ip)
    }

    /// Any connection: also to a registry that a person named, and to one
    /// that this network's DNS server names, unless only what was allowed by
    /// hand is called.
    fn may_connect(&self, ip: IpAddr) -> bool {
        if self.named.contains(&canonical(ip)) && (self.this_machine || !ip.is_loopback()) {
            return true;
        }
        self.admits(ip) || !self.by_hand_only && self.door.is_named_by_dns(ip)
    }

    fn allow(&self, prefix: Prefix) {
        let mut rules = self.rules.lock();
        rules.filter.allow.push(prefix);
        rules.known.clear();
    }
}

/// Devices of the list that are not called, since they are in a private
/// subnet that nobody has allowed yet.
struct Offer {
    prefix: Prefix,
    devices: HashSet<Uuid>,
}

pub struct Session {
    net: Arc<Network>,
    reader: Reader,
    look: Option<Look>,
    peers: Arc<dyn Admits + Send + Sync>,
    allowed: Arc<Allowed>,
    wait: Duration,
    start: Instant,
    held: Vec<(Entry, Words)>,
    /// What the last take of this run did, and its file.
    last: Option<(Option<PathBuf>, Journal)>,
    /// Where such files are; `None`: none is written.
    folder: Option<PathBuf>,
    silent: Silent,
    /// How often Ctrl-C was pressed, and how often when this command began.
    pressed: watch::Receiver<u32>,
    before: u32,
    over: bool,
    stopped: bool,
    /// The commands, and whether a person types them.
    lines: Lines<BufReader<Stdin>>,
    person: bool,
    /// What a person was asked to choose, and has not yet.
    asked: Said,
}

/// A change in words, by the names a person knows.
#[derive(Clone, Debug)]
struct Words {
    /// "Out 1-2 on Stagebox".
    on: String,
    /// What it had: "Show music from Playback laptop", or "off".
    before: String,
    /// What it is given.
    given: String,
}

/// How long the requests that are out may take when a take is stopped.
const LANDING: Duration = Duration::from_secs(1);
/// How many changes of another run's take are named before it is undone.
const NAMED: usize = 8;
/// How many devices an undo looks at together.
const LOOKS_AT_ONCE: usize = 32;

/// What became of cancels. The others got no answer, or none that says so:
/// they may still switch.
#[derive(Default)]
struct Cancels {
    cancelled: Vec<Uuid>,
    /// Before the cancel came.
    switched: Vec<Uuid>,
}

/// How a take ended.
#[derive(Clone, Copy, PartialEq)]
enum End {
    Whole,
    Stopped,
}

impl Session {
    pub fn start(
        args: &Args,
        wait: Duration,
        pressed: watch::Receiver<u32>,
    ) -> Result<Session, String> {
        let folder = match &args.undo_folder {
            _ if args.no_undo_file => None,
            Some(folder) => Some(folder.clone()),
            None => Some(journal::folder().ok_or(
                "no folder is known to keep what an undo needs: --undo-folder, or --no-undo-file",
            )?),
        };
        let filter = PeerFilter {
            local_subnets: !args.no_local_subnets,
            allow: args.allow.clone(),
        };
        let rules = Rules {
            filter,
            since: Instant::now(),
            known: HashMap::new(),
        };
        let allowed = Arc::new(Allowed {
            rules: Ordered::new(Place::Rules, rules),
            door: Door::default(),
            this_machine: args.this_machine,
            by_hand_only: args.no_local_subnets,
            named: args.registry.iter().map(|a| canonical(a.ip())).collect(),
        });
        let mut client = {
            let allowed = Arc::clone(&allowed);
            Client::new(move |to: SocketAddr| allowed.may_connect(to.ip()))
        };
        if args.this_machine {
            client = client.with_loopback().with_own_addresses();
        }
        // (Each call goes the way its registry or its device was found.)
        let door = allowed.door.clone();
        let net = Arc::new(Network::new(client).with_ways(Arc::new(move |to| door.way(to))));
        let seed = u64::from(std::process::id()) ^ tai_now().secs();
        let reader = Reader::start(net.clone(), Config::default(), Limits::default(), seed);
        let mut look = None;
        if args.registry.is_empty() {
            let mut config = browse::config();
            if let Some(interface) = args.interface {
                config.interfaces = InterfaceChoice::Addresses(vec![interface]);
            }
            let mdns = Mdns::start(config).map_err(|e| format!("multicast DNS: {e}"))?;
            let door = allowed.door.clone();
            let allowed = Arc::clone(&allowed);
            let admits: browse::Admits = Arc::new(move |to: SocketAddr| allowed.admits(to.ip()));
            let reader = reader.clone();
            let dns = (!args.no_dns).then(|| {
                let mut dns = DnsBrowseConfig::default();
                dns.servers = (!args.dns_server.is_empty()).then(|| args.dns_server.clone());
                dns.domains = (!args.dns_domain.is_empty()).then(|| args.dns_domain.clone());
                Dns {
                    config: dns,
                    strict: !args.dns_registry_first(),
                }
            });
            let started = Look::start(&mdns, dns, &door, reader, admits);
            let started = started.map_err(|e| e.to_string())?;
            started.set_card(args.card.as_deref());
            look = Some(started);
        } else {
            allowed.door.set_named(&args.registry);
            let via = match args.card.as_deref() {
                None => Via::Routes,
                Some(name) => Door::card(name)
                    .map(Via::Named)
                    .ok_or_else(|| format!("no network card {name} with a link is here"))?,
            };
            let named = args.registry.iter().zip(0..);
            let named: Vec<_> = named
                .map(|(addr, place)| Found {
                    addr: At { addr: *addr, via },
                    priority: place,
                    not_used: None,
                    named: true,
                    by_dns: false,
                })
                .collect();
            reader.set_registries(&named);
        }
        Ok(Session {
            net,
            reader,
            look,
            peers: {
                let allowed = Arc::clone(&allowed);
                Arc::new(move |ip: IpAddr| allowed.admits_device(ip))
            },
            allowed,
            wait,
            start: Instant::now(),
            held: Vec::new(),
            last: None,
            folder,
            silent: Silent::new(),
            before: 0,
            pressed,
            over: false,
            stopped: false,
            lines: BufReader::new(tokio::io::stdin()).lines(),
            person: std::io::stdin().is_terminal(),
            asked: Said::default(),
        })
    }

    pub fn end(&self) {
        if !self.held.is_empty() {
            println!("{} held, not sent", self.held.len());
        }
    }

    /// The next line that is typed, or in the file; `None` at its end, and
    /// when Ctrl-C is pressed.
    pub async fn next_line(&mut self) -> Result<Option<String>, String> {
        let stopped = self.pressed_times(*self.pressed.borrow() + 1);
        tokio::pin!(stopped);
        loop {
            tokio::select! {
                line = self.lines.next_line() => {
                    let line = line.map_err(|e| e.to_string())?;
                    let is_yes = line.as_deref().is_some_and(|l| matches!(l.trim(), "y" | "yes"));
                    return Ok(match self.offered().filter(|_| is_yes) {
                        Some((addr, card)) => Some(format!("use {addr} {}", quoted(&card))),
                        None => line,
                    });
                }
                () = &mut stopped => {
                    self.stopped = true;
                    return Ok(None);
                }
                // (At once, while nobody types.)
                () = tokio::time::sleep(ASKS), if self.person => {
                    let mut asked = std::mem::take(&mut self.asked);
                    self.say_choices(&mut asked, true);
                    self.asked = asked;
                }
            }
        }
    }

    /// Whether the last [`next_line`](Self::next_line) was ended by Ctrl-C.
    pub fn was_stopped(&self) -> bool {
        self.stopped
    }

    /// Whether a person types the commands.
    pub fn has_a_person(&self) -> bool {
        self.person
    }

    /// Ends when Ctrl-C is pressed.
    pub async fn interrupted(&self) {
        // (Read in a statement of its own: held while this waits, it would
        // keep whoever counts the presses from counting this one.)
        let before = *self.pressed.borrow();
        self.pressed_times(before + 1).await;
    }

    /// Whether it was pressed during the last command.
    pub fn was_interrupted(&self) -> bool {
        *self.pressed.borrow() > self.before
    }

    /// Whether the program is to end at once.
    pub fn is_over(&self) -> bool {
        self.over
    }

    fn pressed_times(&self, times: u32) -> impl Future<Output = ()> + Send + 'static {
        let mut pressed = self.pressed.clone();
        async move {
            if pressed.wait_for(|n| *n >= times).await.is_err() {
                std::future::pending().await
            }
        }
    }

    /// Something that sends no change, until Ctrl-C.
    async fn unless_stopped<T>(
        &self,
        done: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        tokio::select! {
            done = done => done,
            () = self.pressed_times(self.before + 1) => {
                Err("stopped; nothing was sent".into())
            }
        }
    }

    /// Does a command. `false`: something of it was not done.
    pub async fn act(&mut self, words: &[String]) -> Result<bool, String> {
        self.before = *self.pressed.borrow();
        crate::interrupt::a_command_begins();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["list"] => {
                let ready = self.unless_stopped(self.ready()).await;
                self.list();
                ready.map(|()| true)
            }
            ["watch"] => tokio::select! {
                done = self.watch(None) => done,
                () = self.interrupted() => Ok(true),
            },
            ["watch", secs] => {
                let secs = secs.parse().map_err(|_| "watch how many seconds?")?;
                tokio::select! {
                    done = self.watch(Some(Duration::from_secs(secs))) => done,
                    () = self.interrupted() => Ok(true),
                }
            }
            ["hold", receiver, "off"] => self.hold(receiver, None).await.map(|()| true),
            ["hold", receiver, sender] => self.hold(receiver, Some(sender)).await.map(|()| true),
            ["held"] => {
                for (_, w) in &self.held {
                    println!("held: {}: {} (now {})", w.on, w.given, w.before);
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
            ["undo"] => self.undo(false).await,
            ["undo", "yes"] => self.undo(true).await,
            ["allow", prefix] => {
                let prefix = prefix.parse().map_err(|e| format!("{prefix}: {e}"))?;
                self.allowed.allow(prefix);
                println!("devices in {prefix} are called, until this program ends");
                Ok(true)
            }
            ["use", registry] => self.use_this(registry, None),
            ["use", registry, card] => self.use_this(registry, Some(card)),
            ["help"] => {
                println!("{HELP}");
                Ok(true)
            }
            _ => Err(format!("no such command: {}\n{HELP}", words.join(" "))),
        }
    }

    fn use_this(&self, addr: &str, card: Option<&str>) -> Result<bool, String> {
        let addr: SocketAddr = addr
            .parse()
            .map_err(|_| "use which registry? ADDRESS:PORT, as the list has it")?;
        let became = self.look.as_ref().map(|l| l.let_in(addr, card));
        match became.unwrap_or(LetIn::Unknown) {
            LetIn::Done => {
                let by = self.look.as_ref().and_then(|l| l.card(addr));
                let by = by.map(|card| format!(", by {card}")).unwrap_or_default();
                println!("{addr} is used{by}, until the link that leads to it is lost again");
                Ok(true)
            }
            LetIn::Which(cards) => Err(format!(
                "on which network card? use {addr} {}",
                cards
                    .iter()
                    .map(|c| quoted(c))
                    .collect::<Vec<_>>()
                    .join(", or ")
            )),
            LetIn::Unknown => Err(format!(
                "no registry at {addr} was found{}; name it with --registry",
                card.map(|c| format!(" on {c}")).unwrap_or_default()
            )),
        }
    }

    /// Says what a person has to choose, and what is taken for one, once for
    /// each time that it comes up. `asked`: what was said, and is so still.
    fn say_choices(&self, asked: &mut Said, person: bool) {
        let one = self.taken_for_one();
        for o in one.iter().filter(|o| !asked.1.contains(o)) {
            println!("{}", one_words(o));
        }
        asked.1 = one;
        let asked = &mut asked.0;
        let choices = self.look.as_ref().map(Look::choices).unwrap_or_default();
        let key = |c: &Choices| {
            let there = c.there.iter().map(|t| t.card.clone()).collect();
            (c.addr, c.away.as_ref().map(|(card, _)| card.clone()), there)
        };
        let keys: Vec<Asked> = choices.iter().map(key).collect();
        for (c, _) in choices
            .iter()
            .zip(&keys)
            .filter(|(_, k)| !asked.contains(k))
        {
            println!("{}", asks_words(c, person));
        }
        *asked = keys;
    }

    fn taken_for_one(&self) -> Vec<TakenForOne> {
        let one = self.look.as_ref().map(Look::taken_for_one);
        one.unwrap_or_default()
    }

    /// The one that "y" is about: one that would take the place of the one
    /// that is away, with nothing else to choose.
    fn offered(&self) -> Option<(SocketAddr, String)> {
        let mut all = self
            .asked
            .0
            .iter()
            .filter(|(_, away, there)| away.is_some() && there.len() == 1);
        let (addr, _, there) = all.next()?;
        all.next().is_none().then(|| (*addr, there[0].clone()))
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
        let begun = Instant::now();
        let wait = async {
            let (mut found, mut since) = (nodes(), Instant::now());
            loop {
                if nodes() != found {
                    (found, since) = (nodes(), Instant::now());
                }
                // (One that has not answered yet is asked again: a busy one,
                // or a busy computer, is not one that is out.)
                let early = begun.elapsed() < ASKED_AGAIN;
                let none = early && self.out_of_reach().is_some() && self.has_nothing();
                // (Nothing is read before a person has chosen: said at once, and
                // not after the wait.)
                if self.is_asking() {
                    return;
                }
                if is_ready() && !none && (found.is_none() || since.elapsed() >= NO_MORE_NODES) {
                    return;
                }
                // (Whether time or a change ends this wait is all one.)
                let _ = tokio::time::timeout(LOOK_AGAIN, changed.changed()).await;
            }
        };
        if tokio::time::timeout(self.wait, wait).await.is_ok() {
            if self.is_asking() {
                return Err(CHOOSE.into());
            }
            // A registry that never answered has given no list to look in.
            let away = self.out_of_reach().filter(|_| self.has_nothing());
            return away.map_or(Ok(()), Err);
        }
        let any = self.reader.with(|s| s.mirrors().next().is_some());
        Err(if any {
            format!("nothing was read whole in {} s", self.wait.as_secs())
        } else if self.has_only_choices() {
            // (The wait was shorter than the search's own time.)
            CHOOSE.into()
        } else {
            format!(
                "no registry and no Node was found in {} s; name one with --registry",
                self.wait.as_secs()
            )
        })
    }

    /// Whether nothing is read, for a person has to choose first: there is no
    /// other registry, and the search has had its time to find one.
    fn is_asking(&self) -> bool {
        self.start.elapsed() >= SEARCHED && self.has_only_choices()
    }

    /// Whether all that was found so far waits for a person to choose.
    fn has_only_choices(&self) -> bool {
        let Some(look) = &self.look else { return false };
        !look.choices().is_empty()
            && look.listed().iter().all(|l| l.registry.not_used.is_some())
            && self.reader.with(|s| s.mirrors().next().is_none())
    }

    /// Whether no sender and no receiver is listed.
    fn has_nothing(&self) -> bool {
        self.reader.with(|s| {
            let all = s.iter(Kind::Sender).chain(s.iter(Kind::Receiver));
            { all }.next().is_none()
        })
    }

    /// Which registries that are to be read do not answer.
    fn out_of_reach(&self) -> Option<String> {
        let all: Vec<_> = self.reader.with(|s| s.registries().collect());
        let away: Vec<String> = all
            .iter()
            .filter(|(_, how)| matches!(how, Standing::Read(Freshness::Stale { .. })))
            .map(|(f, _)| self.registry_words(f.addr.addr))
            .collect();
        let are = if away.len() == 1 { "is" } else { "are" };
        (!away.is_empty()).then(|| format!("registry {} {are} out of reach", away.join(", ")))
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
                Standing::NotUsed(NotUsed::NotPrivate) => {
                    "not used: a DNS server names it, and its address is not one of a private \
                     network; name it yourself with --registry"
                        .to_string()
                }
                Standing::NotUsed(NotUsed::AnotherNetwork) => format!(
                    "not found again since the link that leads to it was lost: not called; if it is \
                     this one: use {}",
                    found.addr
                ),
                Standing::NotUsed(NotUsed::OtherCard) => {
                    "not used: a person has to choose, see below".to_string()
                }
                Standing::NotUsed(why) => format!("not used ({why:?})"),
            };
            let way = self.look.as_ref().and_then(|l| l.found(found.addr.addr));
            let way = way.map(|(way, ago)| found_words(way, ago));
            let card = self.look.as_ref().and_then(|l| l.card(found.addr.addr));
            let card = card.map(|card| format!("by {card}"));
            let way: Vec<String> = card
                .into_iter()
                .chain(way.filter(|w| !w.is_empty()))
                .collect();
            let way = way.join(", ");
            println!(
                "registry {}: {standing}{}",
                self.registry_words(found.addr.addr),
                if way.is_empty() {
                    way
                } else {
                    format!(" ({way})")
                }
            );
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
        let choices = self.look.as_ref().map(Look::choices).unwrap_or_default();
        for c in &choices {
            println!("{}", asks_words(c, false));
        }
        for o in self.taken_for_one() {
            println!("{}", one_words(&o));
        }
        if self.net.is_refused_a_card() {
            println!(
                "note: not every registry or node can be called: what was heard on one network card \
                 has to be called through that one, and the system does not let this program \
                 choose it, or it is not there now"
            );
        }
        if let Some(trouble) = self.look.as_ref().and_then(Look::dns_trouble) {
            println!("note: DNS: {trouble}");
        }
        for offer in self.offers() {
            let n = offer.devices.len();
            let devices = if n == 1 { "device" } else { "devices" };
            println!(
                "note: {n} {devices} in {} not called: another subnet, by the word of {}. \
                 To call them: allow {}",
                offer.prefix,
                self.who_says(),
                offer.prefix
            );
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

    /// The private subnets with devices of the list that are not called.
    fn offers(&self) -> Vec<Offer> {
        let everybody = |_: IpAddr| true;
        let mut all: Vec<Offer> = Vec::new();
        self.reader.with(|s| {
            for (side, kind) in [
                (Side::Receiver, Kind::Receiver),
                (Side::Sender, Kind::Sender),
            ] {
                for (id, _) in s.iter(kind) {
                    let Ok(t) = Target::of(s, side, id, &everybody) else {
                        continue;
                    };
                    let ip = canonical(t.control.addr.ip());
                    if !is_private(ip) || self.peers.admits(ip) {
                        continue;
                    }
                    let len = if ip.is_ipv4() { 24 } else { 64 };
                    let Some(prefix) = Prefix::new(ip, len) else {
                        continue;
                    };
                    match all.iter_mut().find(|o| o.prefix.contains(ip)) {
                        Some(offer) => {
                            offer.devices.insert(t.device);
                        }
                        None => all.push(Offer {
                            prefix,
                            devices: HashSet::from([t.device]),
                        }),
                    }
                }
            }
        });
        all
    }

    /// Whose list it is.
    fn who_says(&self) -> String {
        let reading: Vec<_> = self.reader.with(|s| {
            let read = |(f, how): (Found, Standing)| matches!(how, Standing::Read(_)).then_some(f);
            s.registries().filter_map(read).collect()
        });
        let of = |f: &Found| {
            let by = self.look.as_ref().and_then(|l| l.found(f.addr.addr));
            let by = by
                .map(|(way, _)| found_words(way, None))
                .filter(|w| !w.is_empty());
            let by = by.map(|words| format!(", {words}"));
            format!(
                "registry {}{}",
                self.registry_words(f.addr.addr),
                by.unwrap_or_default()
            )
        };
        let all: Vec<String> = reading.iter().map(of).collect();
        match all.is_empty() {
            true => "the devices themselves".into(),
            false => all.join(" and "),
        }
    }

    /// The Sender or Receiver that a person means: one, or none.
    fn find(&self, side: Side, what: &str) -> Result<Uuid, String> {
        let away = self.out_of_reach();
        self.find_in_list(side, what).map_err(|e| match away {
            Some(away) => format!("{e}; {away}, and may have it"),
            None => e,
        })
    }

    fn find_in_list(&self, side: Side, what: &str) -> Result<Uuid, String> {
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
        let mut asked = (Vec::new(), self.taken_for_one());
        loop {
            self.say_choices(&mut asked, false);
            let over = async {
                match until {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                told = changed.changed() => if told.is_err() { return Ok(true) },
                () = over => return Ok(true),
                () = tokio::time::sleep(ASKS) => {}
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
            self.registry_words(reading.addr.addr)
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
                format!("registry {}: {words}", self.registry_words(f.addr.addr))
            })
            .collect()
    }

    // ---- Changes. ----

    async fn call(&self, call: Call) -> Reply {
        put(Arc::clone(&self.net), call).await
    }

    /// The change that a person asks for, with all that they saw of it: the
    /// Receiver and what is active on it, the Sender and its stream.
    async fn change(&self, receiver: &str, sender: Option<&str>) -> Result<(Entry, Words), String> {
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
        let before = self.had(&active);
        let (item, given) = match sender {
            None => {
                let item = Item::receiver(id, &connect::disconnect_patch());
                (item, "off".to_string())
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
                let given = from(&shown);
                (Item::connect(id, shown, &file), given)
            }
        };
        let words = Words {
            on: format!("{} on {}", target.label, target.device_label),
            before,
            given,
        };
        let entry = Entry {
            control: target.control.clone(),
            side: Side::Receiver,
            item: item.on(target).held(&active.to_string()),
        };
        Ok((entry, words))
    }

    /// What a Receiver has by its own `/active`, in words.
    fn had(&self, active: &serde_json::Value) -> String {
        if active["master_enable"] != true {
            return "off".into();
        }
        let id = active["sender_id"].as_str();
        let Some(id) = id.and_then(|id| id.parse::<Uuid>().ok()) else {
            return "a stream with no sender named".into();
        };
        let shown = self.reader.with(|s| Shown::of(s, id, &*self.peers));
        shown.map_or_else(|| format!("sender {id}, in no list"), |s| from(&s))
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
        let change = self.change(receiver, sender);
        let (entry, words) = self.unless_stopped(change).await?;
        // One change for a Receiver: the last one asked for.
        self.held.retain(|(e, _)| e.item.id != entry.item.id);
        println!("held: {}: {} (now {})", words.on, words.given, words.before);
        self.held.push((entry, words));
        println!("{} held, nothing sent", self.held.len());
        Ok(())
    }

    async fn one(&mut self, receiver: &str, sender: Option<&str>) -> Result<bool, String> {
        let change = self.change(receiver, sender);
        let change = self.unless_stopped(change).await?;
        self.take(vec![change], When::Now).await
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
        let done = self.take(self.held.clone(), when).await?;
        // Sent, or over: what was not done is said, and held no more.
        self.held.clear();
        Ok(done)
    }

    async fn take(&mut self, changes: Vec<(Entry, Words)>, when: When) -> Result<bool, String> {
        // What an undo needs is on the disk before anything is sent.
        let saved = changes.iter().filter_map(|(e, w)| {
            Some(journal::Change {
                saved: Saved::of(&e.control, e.side, &e.item, when)?,
                on: w.on.clone(),
                before: w.before.clone(),
                given: w.given.clone(),
            })
        });
        let mut done = Journal::new(tai_now(), saved.collect());
        let path = match &self.folder {
            Some(folder) => Some(journal::write(folder, &done).map_err(|e| {
                format!(
                    "nothing was sent: what an undo needs cannot be written ({e}); \
                     --no-undo-file goes on without"
                )
            })?),
            None => None,
        };
        if let When::At { due, .. } = when {
            let lead = due.saturating_sub(self.start.elapsed());
            println!(
                "{} to switch in {:.1} s; Ctrl-C cancels",
                changes.len(),
                lead.as_secs_f64()
            );
        }
        let names = changes.iter().map(|(e, w)| (e.item.id, w.clone()));
        let names: HashMap<Uuid, Words> = names.collect();
        let entries = changes.into_iter().map(|(e, _)| e).collect();
        let age = self.reader.age();
        let carried = self.carry(entries, when, age, 1, LANDING).await;
        let (take, end) = match carried {
            Ok(done) => done,
            Err(e) => {
                // (Nothing was sent.)
                if let Some(path) = &path {
                    done.changes.clear();
                    journal::keep(path, &done);
                }
                return Err(e);
            }
        };
        let report = take.report();
        say(&report, &names);
        // Only what may have changed can be undone.
        let mut may: HashSet<Uuid> = [&report.not_done, &report.waiting, &report.done]
            .into_iter()
            .flatten()
            .filter(|l| may_have_changed(&l.outcome))
            .map(|l| l.id)
            .collect();
        if end == End::Stopped {
            let pending = take.undo().pending;
            for id in self.cancel(pending, when, &names).await?.cancelled {
                may.remove(&id);
            }
        }
        done.changes.retain(|c| may.contains(&c.saved.id));
        if let Some(path) = &path {
            journal::keep(path, &done);
        }
        if !done.changes.is_empty() {
            if let Some(path) = &path {
                journal::forget_before(path, tai_now());
            }
            self.last = Some((path, done));
        }
        Ok(end == End::Whole && report.all_done())
    }

    /// Cancels what is scheduled, says for each whether that arrived, and
    /// gives those of which it did, and those that had switched. Another Ctrl-C ends it at once, and says
    /// what is still to happen.
    async fn cancel(
        &mut self,
        pending: Vec<Entry>,
        when: When,
        names: &HashMap<Uuid, Words>,
    ) -> Result<Cancels, String> {
        if pending.is_empty() {
            return Ok(Cancels::default());
        }
        println!("cancelling {}", pending.len());
        let (take, end) = self
            .carry(pending, When::Cancel, None, 2, Duration::ZERO)
            .await?;
        let report = take.report();
        say(&report, names);
        if end == End::Stopped {
            self.over = true;
            let left = match when {
                When::At { due, .. } => due.checked_sub(self.start.elapsed()),
                _ => None,
            };
            let time = match left {
                Some(left) => format!("in {:.1} s", left.as_secs_f64()),
                None => "by now".into(),
            };
            for l in report.waiting.iter().chain(&report.not_done) {
                if let Some(w) = names.get(&l.id).filter(|_| may_still_switch(&l.outcome)) {
                    println!("still set to happen: {}: {} {time}{}", w.on, w.given, id(l));
                }
            }
            println!("ended at once; `undo` in a new run cancels or puts back what it can");
        }
        let switched = |l: &&Line| l.outcome == Outcome::AlreadySwitched;
        Ok(Cancels {
            cancelled: report.done.iter().map(|l| l.id).collect(),
            switched: (report.not_done.iter().filter(switched))
                .map(|l| l.id)
                .collect(),
        })
    }

    /// Carries out a take until it is over, or Ctrl-C was pressed `times`
    /// times since the command began.
    async fn carry(
        &mut self,
        entries: Vec<Entry>,
        when: When,
        age: Option<Duration>,
        times: u32,
        landing: Duration,
    ) -> Result<(Take, End), String> {
        let live = self.live();
        let take = Take::new(entries, when, age, &connect::Config::default(), &live)
            .map_err(|e| e.to_string())?;
        let now = self.start.elapsed();
        let take = take.silent_last(&|ip| {
            self.silent.contains(now, ip) || self.reader.with(|s| s.is_silent(ip))
        });
        let stop = self.pressed_times(self.before + times);
        let net = self.net.clone();
        let (take, stopped) =
            carry_out_until(net, take, self.start, live, |_| (), stop, landing).await;
        self.silent.learn(self.start.elapsed(), &take);
        let end = if stopped { End::Stopped } else { End::Whole };
        Ok((take, end))
    }

    fn live(&self) -> Live {
        Live {
            reader: self.reader.clone(),
            peers: Arc::clone(&self.peers),
        }
    }

    /// What is to be done about each of these changes now, by what its
    /// device shows; and where it is controlled.
    async fn look_at(
        &self,
        changes: &[journal::Change],
    ) -> Vec<Result<(Control, SavedNow), String>> {
        let config = connect::Config::default();
        let mut out = Vec::new();
        for some in changes.chunks(LOOKS_AT_ONCE) {
            let looks: Vec<_> = some
                .iter()
                .map(|c| {
                    let saved = c.saved.clone();
                    let control = saved.control(&*self.peers);
                    let now = {
                        let of = |s: &Sources| Target::of(s, saved.side(), saved.id, &*self.peers);
                        self.reader.with(of).ok().map(|t| t.control)
                    };
                    let (net, config) = (Arc::clone(&self.net), config.clone());
                    tokio::spawn(async move {
                        // Where it was; if it is not there, where the list
                        // has it now.
                        let mut last = "it cannot be called where it was".to_string();
                        for control in control.into_iter().chain(now) {
                            match look(&net, &saved, &control, &config).await {
                                Ok(now) => return Ok((control, now)),
                                Err(e) => last = e,
                            }
                        }
                        Err(last)
                    })
                })
                .collect();
            for look in looks {
                out.push(look.await.unwrap_or_else(|e| Err(e.to_string())));
            }
        }
        out
    }

    /// Asks the person at the terminal. Of a file of commands nobody can be
    /// asked: `undo yes` says it.
    async fn asks(&mut self, question: &str) -> Result<bool, String> {
        if !self.person {
            return Err("nobody to ask here; to undo it: undo yes".into());
        }
        print!("{question}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let stopped = self.pressed_times(self.before + 1);
        let line = tokio::select! {
            line = self.lines.next_line() => line.map_err(|e| e.to_string())?,
            () = stopped => None,
        };
        let line = line.unwrap_or_default();
        Ok(matches!(line.trim(), "y" | "yes" | "Y" | "Yes"))
    }

    async fn undo(&mut self, yes: bool) -> Result<bool, String> {
        let own = self.last.is_some();
        let last = match (self.last.take(), &self.folder) {
            (Some(last), _) => Some(last),
            (None, Some(folder)) => journal::newest(folder)?.map(|(p, j)| (Some(p), j)),
            (None, None) => None,
        };
        let (path, mut journal) = last.ok_or("nothing to undo")?;
        let ago = tai_now().checked_sub(journal.taken);
        let ago = ago.map_or("an unknown time".into(), |t| time(t.secs()));
        if !own {
            // Somebody else's, perhaps, on this computer: it is named, and
            // a person says yes.
            println!("the last take was made in another run of this program, {ago} ago:");
            for c in journal.changes.iter().take(NAMED) {
                println!("  {}: {} (was {})", c.on, c.given, c.before);
            }
            if let Some(more) = journal.changes.len().checked_sub(NAMED).filter(|n| *n > 0) {
                println!("  and {more} more");
            }
            if !yes && !self.asks("undo it? yes or no: ").await? {
                println!("nothing was undone");
                return Ok(false);
            }
        }
        println!(
            "undoing the take of {ago} ago: {} to look at",
            journal.changes.len()
        );
        let undone = self.undo_these(&mut journal).await;
        if let Some(path) = &path {
            journal::keep(path, &journal);
        }
        if !journal.changes.is_empty() {
            self.last = Some((path, journal));
        }
        undone
    }

    /// Undoes what is still these changes' doing, and leaves in `journal`
    /// what is still to be undone.
    async fn undo_these(&mut self, journal: &mut Journal) -> Result<bool, String> {
        // A sender that is put back is compared with the list.
        if let Err(e) = self.unless_stopped(self.ready()).await {
            if self.was_interrupted() {
                return Err(e);
            }
            println!("note: {e}; a sender that is in no list is not put back");
        }
        let mut good = true;
        let mut todo = journal.changes.clone();
        // Twice: a change may switch right before its cancel arrives.
        let mut early: Vec<Uuid> = Vec::new();
        for pass in 0..2 {
            let looks = async { Ok(self.look_at(&todo).await) };
            let looks = self.unless_stopped(looks).await;
            // (What the first pass did is said above, one by one.)
            let looks = looks.map_err(|e| match pass {
                0 => e,
                _ => not_put_back(&todo, &early),
            })?;
            let mut settled: Vec<Uuid> = Vec::new();
            let (mut cancels, mut backs) = (Vec::new(), Vec::new());
            let mut names = HashMap::new();
            for (c, look) in todo.iter().zip(looks) {
                let (one, is) = (&c.on, c.saved.id);
                match look {
                    Err(e) => {
                        println!("not undone: {one}: {e} [{is}]");
                        good = false;
                    }
                    Ok((_, SavedNow::Nothing)) => {
                        println!("{one}: has {}, as before [{is}]", c.before);
                        settled.push(is);
                    }
                    Ok((_, SavedNow::NotOurs)) => {
                        println!("left as it is: {one}: somebody else has changed it since [{is}]");
                        good = false;
                        settled.push(is);
                    }
                    Ok((control, now)) => {
                        let (to, item) = match now {
                            SavedNow::Cancel(item) => (&mut cancels, item),
                            SavedNow::PutBack(item) => (&mut backs, item),
                            SavedNow::Nothing | SavedNow::NotOurs => continue,
                        };
                        let side = c.saved.side();
                        to.push(Entry {
                            control,
                            side,
                            item,
                        });
                        let words = Words {
                            on: c.on.clone(),
                            before: c.before.clone(),
                            given: c.given.clone(),
                        };
                        names.insert(is, words);
                    }
                }
            }
            let mut switched = Vec::new();
            if !cancels.is_empty() {
                let of = |e: &Entry| journal.changes.iter().find(|c| c.saved.id == e.item.id);
                let tai = cancels.first().and_then(of).and_then(|c| c.saved.time);
                let left = tai.and_then(|t| t.checked_sub(tai_now()));
                let left = left.map_or(Duration::ZERO, |t| Duration::from_secs(t.secs()));
                let when = When::At {
                    tai: tai.unwrap_or_default(),
                    due: self.start.elapsed() + left,
                };
                let all: Vec<Uuid> = cancels.iter().map(|e| e.item.id).collect();
                let ended = self.cancel(cancels, when, &names).await?;
                early = ended.switched;
                // (Looked at again: it has switched, or nobody knows.)
                switched = all;
                switched.retain(|id| !ended.cancelled.contains(id));
                settled.extend(ended.cancelled);
            }
            if !backs.is_empty() && !self.over {
                // (Said the other way round: now what it had before.)
                for w in names.values_mut() {
                    std::mem::swap(&mut w.before, &mut w.given);
                }
                let (take, end) = self.carry(backs, When::Now, None, 1, LANDING).await?;
                let report = take.report();
                say(&report, &names);
                good &= end == End::Whole && report.all_done();
                settled.extend(report.done.iter().map(|l| l.id));
            }
            journal.changes.retain(|c| !settled.contains(&c.saved.id));
            todo.retain(|c| switched.contains(&c.saved.id));
            if todo.is_empty() || self.was_interrupted() {
                break;
            }
        }
        Ok(good && todo.is_empty())
    }
}

/// `/staged`, then `/active`: the other way round a change that switched in
/// between would look as if it had never been.
async fn look(
    net: &Arc<Network>,
    saved: &Saved,
    control: &Control,
    config: &connect::Config,
) -> Result<SavedNow, String> {
    let read = |view, what: &'static str| {
        let call = connect::read(control, saved.side(), saved.id, view, CallId(0), config);
        let net = Arc::clone(net);
        async move {
            match put(net, call).await {
                Reply::Answer { status: 200, body } => {
                    String::from_utf8(body).map_err(|_| format!("its {what} settings are no text"))
                }
                Reply::Answer { status, .. } => {
                    Err(format!("its {what} settings: status {status}"))
                }
                Reply::Failed(f) => Err(format!("its {what} settings: no answer ({f})")),
            }
        }
    };
    let staged = match saved.time {
        Some(_) => Some(read(View::Staged, "staged").await?),
        None => None,
    };
    let active = read(View::Active, "active").await?;
    Ok(saved.now(&active, staged.as_deref(), config))
}

async fn put(net: Arc<Network>, call: Call) -> Reply {
    let call = HttpCall {
        addr: call.addr,
        method: call.method,
        target: call.target,
        body: call.body,
        limit: call.limit,
        timeout: call.timeout,
    };
    match net.http(call, Arc::new(|| ())).await {
        HttpEnd::Answer(head, body) => Reply::Answer {
            status: head.status,
            body,
        },
        HttpEnd::TooLarge(_) => Reply::Failed(Failure::TooLarge),
        HttpEnd::Failed(f) => Reply::Failed(f),
    }
}

/// "Band from Stage left".
fn from(sender: &Shown) -> String {
    format!("{} from {}", sender.label, sender.device_label)
}

fn time(secs: u64) -> String {
    match secs {
        0..=119 => format!("{secs} s"),
        120..=7_199 => format!("{} min", secs / 60),
        7_200..=172_799 => format!("{} h", secs / 3_600),
        _ => format!("{} days", secs / 86_400),
    }
}

/// Whether something of a change may be on its device.
fn may_have_changed(outcome: &Outcome) -> bool {
    matches!(
        outcome,
        Outcome::Waiting
            | Outcome::Accepted
            | Outcome::Active { .. }
            | Outcome::AcceptedNotShown { .. }
            | Outcome::NotConfirmed { .. }
            | Outcome::NoAnswer {
                stage: Stage::Request | Stage::After,
                ..
            }
    )
}

/// Whether a change may still switch, by how its cancel ended.
fn may_still_switch(outcome: &Outcome) -> bool {
    !matches!(
        outcome,
        Outcome::Cancelled | Outcome::AlreadySwitched | Outcome::NothingWaits
    )
}

/// The ID behind the names.
fn id(l: &Line) -> String {
    let side = match l.side {
        Side::Sender => "sender",
        Side::Receiver => "receiver",
    };
    format!(" [{side} {} at {}]", l.id, l.addr)
}

/// "the group 239.69.1.10": a setting that a device kept, for a person.
fn what_stayed(d: &Difference) -> String {
    let value = d.shown.trim_matches('"');
    match d.what.rsplit('.').next().unwrap_or(&d.what) {
        "transport_file" => "the transport file".into(),
        "multicast_ip" => format!("the group {value}"),
        "source_ip" => format!("the source {value}"),
        "destination_port" => format!("the port {value}"),
        "interface_ip" => format!("the interface {value}"),
        _ => format!("{} {value}", d.what),
    }
}

/// Prints what became of a take: how many of how many, then each by its
/// name, what was not done first.
fn say(report: &Report, names: &HashMap<Uuid, Words>) {
    let whole = report.to_string();
    println!("{}", whole.lines().next().unwrap_or_default());
    for l in &report.not_done {
        let Some(w) = names.get(&l.id) else { continue };
        let (outcome, id) = (&l.outcome, id(l));
        match outcome {
            Outcome::AlreadySwitched => println!(
                "not done: {}: the cancel came too late, now {} (was {}){id}",
                w.on, w.given, w.before
            ),
            _ => println!(
                "not done: {}: {outcome} (asked: {}; it had: {}){id}",
                w.on, w.given, w.before
            ),
        }
    }
    for l in &report.waiting {
        let Some(w) = names.get(&l.id) else { continue };
        println!(
            "not over: {}: {} (asked: {}; it had: {}){}",
            w.on,
            l.outcome,
            w.given,
            w.before,
            id(l)
        );
    }
    for l in &report.done {
        let Some(w) = names.get(&l.id) else { continue };
        let more = match &l.outcome {
            Outcome::Cancelled => {
                println!("cancelled: {}: keeps {}{}", w.on, w.before, id(l));
                continue;
            }
            Outcome::Active { answered: false } => {
                "; the request got no answer, the device shows it".to_string()
            }
            Outcome::Off { rest } => {
                let what: Vec<String> = rest.iter().map(what_stayed).collect();
                format!(
                    "; still set there, of no effect while it is off: {}",
                    what.join(", ")
                )
            }
            _ => String::new(),
        };
        println!(
            "{}: now {} (was {}){more}{}",
            w.on,
            w.given,
            w.before,
            id(l)
        );
    }
    for line in whole.lines().filter(|l| l.starts_with("note: ")) {
        println!("{line}");
    }
}

/// What an undo that was stopped in its second pass leaves: `early`, those
/// that had switched before their cancel came.
fn not_put_back(left: &[journal::Change], early: &[Uuid]) -> String {
    let mut out = "stopped".to_string();
    for c in left {
        let words = match early.contains(&c.saved.id) {
            true => "switched before the cancel came, and is not put back",
            false => "did not answer the cancel, and may still switch",
        };
        out += &format!("; {} {words}", c.on);
    }
    out
}

/// An address, the card of the one that is away, and the cards of those that
/// are there.
type Asked = (SocketAddr, Option<String>, Vec<String>);

/// What was said of that, and of those that are taken for one.
type Said = (Vec<Asked>, Vec<TakenForOne>);

fn one_words(o: &TakenForOne) -> String {
    format!(
        "note: {} is heard under one name on {}, and taken for one; it is called through {}. If \
         they are two networks: --card",
        o.addr,
        o.cards.join(" and "),
        o.using
    )
}

/// How often it is looked whether a person has to choose.
const ASKS: Duration = Duration::from_millis(500);

fn quoted(word: &str) -> String {
    if word.contains(char::is_whitespace) {
        format!("\"{word}\"")
    } else {
        word.to_owned()
    }
}

/// "The registry on Ethernet has been silent for 12 s. There is one on Wi-Fi
/// at the same address ("Hall", 192.0.2.10:8010). Use it? y"
fn asks_words(c: &Choices, person: bool) -> String {
    let what = if c.nodes { "node" } else { "registry" };
    let of = |t: &browse::Choice| {
        let by = if t.by_dns {
            ", by a DNS server's word"
        } else {
            ""
        };
        format!("{} ({}{by})", t.card, label(&t.label))
    };
    let there: Vec<String> = c.there.iter().map(of).collect();
    let commands: Vec<String> = (c.there.iter())
        .map(|t| format!("use {} {}", c.addr, quoted(&t.card)))
        .collect();
    let commands = commands.join(", or ");
    match &c.away {
        Some((away, silent)) => {
            let how = match person && c.there.len() == 1 {
                true => "Use it? y".to_string(),
                false => format!("To use it: {commands}"),
            };
            format!(
                "The {what} on {away} has been silent for {}. There is one on {} at the same \
                 address, {}. {how}",
                time(silent.as_secs()),
                there.join(" and on "),
                c.addr
            )
        }
        None => format!(
            "Two at {}, each on a network card of its own: a {what} on {}. None is called before \
             you choose: {commands}",
            c.addr,
            there.join(" and on ")
        ),
    }
}

/// "found by DNS server 192.0.2.10, last confirmed 5 min ago". Of one that
/// announces itself and is there, nothing: that is the usual case.
fn found_words(way: Way, ago: Option<Duration>) -> String {
    let way = match way {
        Way::DnsServer(server) => Some(format!("found by DNS server {}", server.ip())),
        Way::Multicast => None,
    };
    let ago = ago.map(|ago| format!("last confirmed {} ago", time(ago.as_secs())));
    let words: Vec<String> = way.into_iter().chain(ago).collect();
    words.join(", ")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_undo_that_is_stopped_says_what_it_leaves_and_no_more_than_it_knows() {
        let change = |on: &str, id: u8| -> journal::Change {
            let id = Uuid::new_v4([id; 16]);
            let saved = serde_json::json!({"is_sender": false, "id": id,
                "addr": {"addr": "192.0.2.1:80", "via": "Routes"}, "version": "v1.1", "base": "/", "node": null,
                "node_api": null, "before": "{}", "asked": "{}", "time": null});
            journal::Change {
                saved: serde_json::from_value(saved).unwrap(),
                on: on.into(),
                before: String::new(),
                given: String::new(),
            }
        };
        let left = [change("In 1 on Amp 1", 1), change("In 1 on Amp 2", 2)];
        assert_eq!(
            not_put_back(&left, &[left[0].saved.id]),
            "stopped; In 1 on Amp 1 switched before the cancel came, and is not put back; \
             In 1 on Amp 2 did not answer the cancel, and may still switch"
        );
    }
}
