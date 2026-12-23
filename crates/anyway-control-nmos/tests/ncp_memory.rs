// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the IS-12 sessions hold at their limits: the most it can be, worked
//! out from the limits ([`most`]), against a budget; and what it is with
//! everything full at once, by an allocator that counts, against that sum.
//! Full is every session open, each with a large answer behind it, a message
//! in fragments half sent and as much waiting as may, none reading; and then
//! the message that takes the most memory to read and to answer.
//! One test in this file, since the count is of the whole program.
//!
//! Nothing here depends on the machine's speed: the connections are pipes in
//! memory with room for 1 KiB, on one thread, and the clock stands still, so
//! no write is given up and no kernel buffer takes a part of what is sent.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::ncp::message::{parse, MAX_COMMANDS, MAX_GROWTH};
use anyway_control_nmos::ncp::monitor::{Observation, Reading};
use anyway_control_nmos::ncp::net::{Ncp, Options, UncheckedRequest};
use anyway_control_nmos::ncp::{
    Access, Config, Device, Direction, Host, Monitored, NoLabels, PATH,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is handed to the system's allocator as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = LIVE.fetch_add(layout.size(), SeqCst) + layout.size();
        PEAK.fetch_max(now, SeqCst);
        // SAFETY: as the caller promises.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), SeqCst);
        // SAFETY: as the caller promises.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The room in each pipe: what a client that does not read takes.
const PIPE: usize = 1024;

/// The head of a text message as a client frames it, its mask zero (RFC 6455
/// section 5.2).
fn head(len: usize) -> Vec<u8> {
    let mut f = vec![0x81, 0x80 | 127];
    f.extend((len as u64).to_be_bytes());
    f.extend([0; 4]);
    f
}

fn frame(text: &[u8]) -> Vec<u8> {
    let mut f = head(text.len());
    f.extend(text);
    f
}

/// Reads one text message of the server.
async fn read(c: &mut DuplexStream) -> usize {
    assert_eq!(c.read_u8().await.unwrap(), 0x81);
    let mut left = match c.read_u8().await.unwrap() {
        126 => usize::from(c.read_u16().await.unwrap()),
        127 => usize::try_from(c.read_u64().await.unwrap()).unwrap(),
        n => usize::from(n),
    };
    let len = left;
    let mut part = [0u8; PIPE];
    while left > 0 {
        let n = left.min(PIPE);
        left -= c.read(&mut part[..n]).await.unwrap();
    }
    len
}

/// As many turns for the sessions as they can use.
async fn settle() {
    for _ in 0..2_000 {
        tokio::task::yield_now().await;
    }
}

/// What the model holds and says, which no limit of the sessions bounds.
struct Model {
    /// The descriptors, held once from their first use.
    descriptors: usize,
    /// The longest result of one command.
    result: usize,
    /// The longest notification.
    notification: usize,
}

/// The most the sessions can hold, from the limits, on a 64-bit machine.
fn most(o: &Options, model: &Model) -> usize {
    // Sessions being closed are there beside the open ones, never as many.
    let sessions = 2 * o.max_sessions;
    // The longest message read, and 1 KiB over it to be answered with an
    // error. The buffer a frame is read into may have twice its room, and so
    // may the text that fragments are put together in, beside the one it
    // grew out of.
    let reading = 5 * (o.max_message_bytes + 1024);
    // The buffers for reading and for control frames, the task, and the
    // places of the messages that wait.
    let session = reading + 12 * 1024;
    // One message at a time is carried out: its values, and the text a
    // string is unescaped into.
    let values = (MAX_GROWTH + 4) * o.max_message_bytes;
    // Its answer, which passes its limit by one result and the refusals of
    // the other commands, in a text that doubles; and that result as values,
    // at most all descriptors.
    let answer = 3 * (o.max_response_bytes + model.result + MAX_COMMANDS * 150);
    // The commands one message can hold, the shortest: 2 maps and 5 commas.
    let value = size_of::<serde_json::Value>();
    let comma = if value > 32 {
        3 * (value + 32) + 32
    } else {
        160
    };
    let commands = MAX_COMMANDS.min(MAX_GROWTH * o.max_message_bytes / (2 * 640 + 5 * comma));
    // What they change, kept once for all sessions: a reset changes 9
    // properties, as values and then as 1,300 bytes of text; what was sent
    // as labels; and the members of a block, as values and as text.
    let changes = commands * 4000 + 2 * o.max_message_bytes + 8 * model.notification;
    // The message made of it for one session, and its frame: closed at 16
    // KiB, or one notification.
    let notifications = changes + 4 * model.notification.max(16 * 1024);
    sessions * session
        + o.max_waiting_total
        + values
        + answer
        + 2 * model.descriptors
        + notifications
        // The tables of sessions, addresses and notes.
        + 32 * 1024
}

/// A session of `ncp`, upgraded.
async fn connect(ncp: &Ncp) -> DuplexStream {
    let (mut c, server) = tokio::io::duplex(PIPE);
    let ncp = ncp.clone();
    tokio::spawn(async move {
        let request = UncheckedRequest {
            method: "GET".into(),
            target: PATH.into(),
            host: Some("127.0.0.1".into()),
            websocket_key: Some("dGhlIHNhbXBsZSBub25jZQ==".into()),
            ..UncheckedRequest::default()
        };
        let peer = [127, 0, 0, 1].into();
        ncp.upgrade(server, &request, peer, Access::Read).await;
    });
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        answer.push(c.read_u8().await.unwrap());
    }
    assert!(answer.starts_with(b"HTTP/1.1 101 "));
    c
}

/// Fills all there is to fill: the most bytes held meanwhile, what waited in
/// the end, and the most there can be.
async fn filled(options: Options, model: &Model) -> (usize, usize, usize) {
    let bound = most(&options, model);
    let sessions = options.max_sessions;
    let (each, total) = (options.max_waiting_bytes, options.max_waiting_total);
    let longest = options.max_message_bytes;
    let device = Device::new(Config::default(), "Desk");
    let ncp = Ncp::new(device, Box::new(NoLabels), options);
    let one = &QUESTION[QUESTION.find("[{").unwrap() + 1..QUESTION.len() - 2];
    let ask = |n: usize| {
        format!(
            "{{\"messageType\":0,\"commands\":[{}]}}",
            vec![one; n].join(",")
        )
    };
    // As many questions as are taken at once: more than are answered.
    let most_asked = (1..=MAX_COMMANDS)
        .rev()
        .find(|&n| parse(&ask(n), longest).is_ok())
        .unwrap();
    let questions = ask(most_asked);
    let question = frame(questions.as_bytes());
    let subscribe = frame(br#"{"messageType":3,"subscriptions":[2]}"#);
    let name = "x".repeat(model.notification - 200);

    let before = LIVE.load(SeqCst);
    PEAK.store(before, SeqCst);
    let mut clients = Vec::new();
    for _ in 0..sessions {
        let mut c = connect(&ncp).await;
        c.write_all(&subscribe).await.unwrap();
        read(&mut c).await;
        // A large answer, read: nothing of it stays.
        c.write_all(&question).await.unwrap();
        read(&mut c).await;
        // A message in fragments: a little over half of the longest, a byte,
        // so that its text doubles, and the longest frame but for its end.
        let half = longest / 2 + 600;
        for (first, len, sent) in [
            (0x01, half, half),
            (0x00, 1, 1),
            (0x80, longest + 1024, longest + 1023),
        ] {
            let mut part = head(len);
            part[0] = first;
            part.resize(part.len() + sent, b' ');
            c.write_all(&part).await.unwrap();
        }
        clients.push(c);
    }
    settle().await;
    // From here on nobody reads. A message to all, until one more would
    // pass the limit of each or of all together.
    let mut sent = 0;
    let mut step = 0;
    loop {
        if step > 0 && ((sent + 1) * step > each || (sent + 1) * step * sessions > total) {
            break;
        }
        ncp.with_device(|d, _| d.set_name(&format!("{sent:04}{name}")));
        sent += 1;
        step = ncp.waiting_bytes() / sessions / sent;
        settle().await;
    }
    let waiting = ncp.waiting_bytes();
    assert_eq!(ncp.sessions(), sessions, "all are open");
    assert_eq!(waiting, sent * step * sessions, "all wait for all of it");
    // With all that waiting, the questions once more.
    ncp.with_device(|d, _| {
        let s = d.connect();
        d.receive(s, &questions, Access::Read, &mut NoLabels);
        d.disconnect(s);
    });
    (PEAK.load(SeqCst) - before, waiting, bound)
}

/// Messages of every shape that grows, as long as they are taken: the most
/// memory one takes, against what [`most`] counts for it.
fn values_are_bounded(longest: usize) {
    for unit in [
        r#"{"":0}"#,
        r#"{"a":{"b":{"c":0}}}"#,
        r#"{"a":0,"b":0,"c":0,"d":0,"e":0,"f":0,"g":0,"h":0,"i":0,"j":0,"k":0,"l":0}"#,
        "0",
        "[0]",
        "[[]]",
        r#""""#,
        r#""\n\n\n\n\n\n\n\n\n\n\n\n\n""#,
    ] {
        let mut taken = 0;
        for n in (1..=longest / 2).step_by(longest / 512) {
            let text = format!(
                "{{\"messageType\":0,\"commands\":[],\"x\":[{}]}}",
                vec![unit; n].join(",")
            );
            let before = LIVE.load(SeqCst);
            PEAK.store(before, SeqCst);
            if parse(&text, longest).is_err() {
                break;
            }
            let peak = PEAK.load(SeqCst) - before;
            taken = taken.max(peak);
        }
        assert!(taken > 0, "{unit}: none was taken");
        assert!(taken <= (MAX_GROWTH + 4) * longest, "{unit}: {taken}");
    }
    // One object with ever more entries, in either order.
    for up in [true, false] {
        for n in (100..5_000).step_by(300) {
            let key = |i: usize| format!("\"{:04}\":0", if up { i } else { 9_999 - i });
            let all: Vec<String> = (0..n).map(key).collect();
            let text = format!(
                "{{\"messageType\":0,\"commands\":[],\"x\":{{{}}}}}",
                all.join(",")
            );
            let before = LIVE.load(SeqCst);
            PEAK.store(before, SeqCst);
            if parse(&text, longest).is_ok() {
                let peak = PEAK.load(SeqCst) - before;
                assert!(peak <= (MAX_GROWTH + 4) * longest, "{n} entries: {peak}");
            }
        }
    }
}

const QUESTION: &str = r#"{"messageType":0,"commands":[{"handle":1,"oid":3,"methodId":{"level":1,"index":1},"arguments":{"id":{"level":3,"index":2}}}]}"#;

#[tokio::test(start_paused = true)]
async fn every_session_at_its_limits_stays_in_the_budget() {
    // The descriptors are read first: how much they are, and their text.
    let mut device = Device::new(Config::default(), "Desk");
    let s = device.connect();
    let before = LIVE.load(SeqCst);
    device.receive(s, QUESTION, Access::Read, &mut NoLabels);
    let result = device.take_outgoing()[0].1.len();
    let descriptors = LIVE.load(SeqCst) - before;
    drop(device);
    println!("descriptors: {descriptors} bytes, as text {result}");

    let mut small = Options::default();
    small.max_sessions = 4;
    small.max_per_peer = 4;
    small.max_waiting_bytes = 128 * 1024;
    small.max_waiting_total = 512 * 1024;
    small.max_response_bytes = 64 * 1024;
    small.max_message_bytes = 8 * 1024;
    let mut ordinary = Options::default();
    ordinary.max_per_peer = ordinary.max_sessions;
    for (what, options, notification, budget) in [
        ("small", small, 8_000, 3),
        ("ordinary", ordinary, 20_000, 32),
    ] {
        let total = options.max_waiting_total;
        values_are_bounded(options.max_message_bytes);
        let model = Model {
            descriptors,
            result,
            notification,
        };
        many_changes(what, &options, descriptors, result).await;
        let (peak, waited, bound) = filled(options, &model).await;
        println!("{what}: {peak} bytes at most, {waited} waiting of {total}; never over {bound}");
        // Also with serde_json's `preserve_order`, whose values are larger.
        // The least to spare is 41 kB: small, with `preserve_order`.
        let budget = budget * 1024 * 1024;
        assert!(
            bound < budget,
            "{what}: the sum of the limits, {bound} bytes, is over the budget of {budget}. \
             Something in `most` grew: what a session holds (`session`), a message as values \
             (`values`, `MAX_GROWTH`), an answer, the descriptors, or what a command changes \
             (`changes`: 4,000 bytes each, a reset's 9 properties). Hold less of it, or lower \
             the limits of this profile in the test and in docs/design/nmos-is12.md; do not \
             raise the budget."
        );
        assert!(peak <= bound, "{what}: {peak} of {bound}");
        assert!(peak > waited, "{what}: {peak}, {waited} waiting");
        // By the size of the messages, not by any clock: within one of each.
        assert!(waited > total * 9 / 10, "filled: {waited} of {total}");
    }
}

/// Keeps every label.
struct Labels;

impl Host for Labels {
    fn keep_label(&mut self, _: &[String], _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
}

/// Commands of one message, each made by `one` with its number: as many as
/// are taken, at most `most`.
fn as_many(o: &Options, most: usize, one: impl Fn(usize) -> String) -> (usize, String) {
    let message = |n: usize| {
        let all: Vec<String> = (0..n).map(&one).collect();
        format!(r#"{{"messageType":0,"commands":[{}]}}"#, all.join(","))
    };
    (1..=most.min(MAX_COMMANDS))
        .rev()
        .map(|n| (n, message(n)))
        .find(|(_, text)| parse(text, o.max_message_bytes).is_ok())
        .unwrap()
}

/// The first object ID of a monitor.
const FIRST: usize = 100;

/// Receivers with a fault behind them: something in every message and
/// counter.
fn faulty(receivers: usize) -> Device {
    let id = |n: usize| -> Uuid { format!("5c5c5c5c-0000-4000-8000-{n:012x}").parse().unwrap() };
    let mut device = Device::new(Config::default(), "Desk");
    let monitors: Vec<Monitored> = (0..receivers)
        .map(|n| Monitored {
            id: id(n),
            direction: Direction::Receiver,
            label: format!("Out {n}"),
        })
        .collect();
    device.set_monitors(&monitors);
    let look = |alive: u64, reading: Reading| Observation {
        active: true,
        activation: 1,
        taken: 0,
        alive,
        link: reading.clone(),
        connection: reading.clone(),
        synchronization: reading.clone(),
        source: Some("internal".into()),
        stream: reading,
        lost: vec![],
        late: vec![],
    };
    for n in 0..receivers {
        for (at, reading) in [
            (0, Reading::Healthy),
            (20, Reading::Healthy),
            (40, Reading::Unhealthy("a fault".into())),
            (60, Reading::Unhealthy("a fault".into())),
        ] {
            let now = Duration::from_secs(at);
            device.observe(Direction::Receiver, id(n), &look(at, reading), now);
        }
    }
    device.take_outgoing();
    device
}

/// Commands of one session, told to all sessions: the most it takes with
/// what then waits, and what waits.
async fn told(o: &Options, device: Device, text: &str) -> (usize, usize) {
    let sessions = o.max_sessions;
    let oids: Vec<String> = (FIRST..FIRST + 256).map(|n| n.to_string()).collect();
    let subscribe = format!(
        r#"{{"messageType":3,"subscriptions":[4,{}]}}"#,
        oids.join(",")
    );
    let ncp = Ncp::new(device, Box::new(NoLabels), o.clone());
    let mut clients = Vec::new();
    for _ in 0..sessions {
        let mut c = connect(&ncp).await;
        c.write_all(&frame(subscribe.as_bytes())).await.unwrap();
        read(&mut c).await;
        clients.push(c);
    }
    settle().await;
    let before = LIVE.load(SeqCst);
    PEAK.store(before, SeqCst);
    ncp.with_device(|d, _| {
        let s = d.connect();
        d.receive(s, text, Access::Administer, &mut Labels);
        d.disconnect(s);
    });
    let peak = PEAK.load(SeqCst) - before;
    assert_eq!(ncp.sessions(), sessions, "all are open");
    let waits = ncp.waiting_bytes();
    // Gone before anything else is measured.
    drop(clients);
    settle().await;
    assert_eq!(ncp.sessions(), 0);
    (peak, waits)
}

/// The messages that change most, with everybody told: resets, each of
/// another Receiver, and labels of one, each of which changes its block's
/// list of members too.
async fn many_changes(what: &str, o: &Options, descriptors: usize, result: usize) {
    for receivers in [16, 256] {
        let resets = as_many(o, receivers, |n| {
            let oid = FIRST + n;
            format!(r#"{{"handle":1,"oid":{oid},"methodId":{{"level":4,"index":3}}}}"#)
        });
        let labels = as_many(o, MAX_COMMANDS, |n| {
            format!(
                r#"{{"handle":1,"oid":{FIRST},"methodId":{{"level":1,"index":2}},"arguments":{{"id":{{"level":1,"index":6}},"value":"{n}"}}}}"#
            )
        });
        let settings = as_many(o, MAX_COMMANDS, |n| {
            let delay = 4 + n % 2;
            format!(
                r#"{{"handle":1,"oid":{FIRST},"methodId":{{"level":1,"index":2}},"arguments":{{"id":{{"level":3,"index":3}},"value":{delay}}}}}"#
            )
        });
        for (which, (n, text)) in [
            ("resets", resets),
            ("labels", labels),
            ("settings", settings),
        ] {
            // What one session is told.
            let mut device = faulty(receivers);
            let s = device.connect();
            let all: Vec<String> = (FIRST..FIRST + receivers).map(|n| n.to_string()).collect();
            let subscribe = format!(
                r#"{{"messageType":3,"subscriptions":[4,{}]}}"#,
                all.join(",")
            );
            device.receive(s, &subscribe, Access::Administer, &mut Labels);
            device.take_outgoing();
            device.receive(s, &text, Access::Administer, &mut Labels);
            let out = device.take_outgoing();
            let count = |k: &str| -> usize { out.iter().map(|(_, t)| t.matches(k).count()).sum() };
            assert_eq!(count("\"status\":200"), n, "{which}");
            let longest = out[1..].iter().map(|(_, t)| t.len()).max().unwrap();
            if which == "resets" {
                assert_eq!(count("propertyId"), 9 * n);
                assert!(longest <= 16 * 1024 + 2, "{longest}");
            } else if which == "settings" {
                assert_eq!(count("propertyId"), n);
            } else {
                // Each label, and the members once.
                assert_eq!(count("propertyId"), n + 1);
                assert_eq!(count(&format!("\"userLabel\":\"{}\"", n - 1)), 1);
            }
            drop((device, out));

            let (peak, waits) = told(o, faulty(receivers), &text).await;
            println!("{what}, {n} {which}, {receivers} Receivers: {peak}, {waits} waiting");
            let model = Model {
                descriptors,
                result,
                notification: longest,
            };
            // What waits is counted in the sum whole.
            let bound = most(o, &model) - o.max_waiting_total + waits;
            assert!(peak <= bound, "{which}, {receivers}: {peak} of {bound}");
            // Nor does it need the sessions' own share, which is idle here.
            let idle = 2 * o.max_sessions * (5 * (o.max_message_bytes + 1024) + 12 * 1024);
            assert!(peak <= bound - idle, "{which}, {receivers}: {peak}");
        }
    }
}
