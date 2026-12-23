// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The program against a registry of ours and made-up devices, over real
//! sockets on loopback TCP. Every run names the registry, so no multicast
//! DNS is started.

mod mock;

use std::net::SocketAddr;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyway_control_nmos::registry::{Config, Registry};
use anyway_control_nmos::Uuid;
use anyway_control_nmos_net::controller::client::Network;
use anyway_control_nmos_net::peer::PeerFilter;
use anyway_control_nmos_net::registry::{serve, Options};
use anyway_http::client::Client;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

struct Hall {
    registry: SocketAddr,
    stage: mock::Node,
    amps: Vec<mock::Node>,
}

/// A registry, a stagebox with a Sender, and five amplifiers of which the
/// third refuses.
async fn hall() -> Hall {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let registry = listener.local_addr().unwrap();
    let mut options = Options::default();
    options.peers = PeerFilter::loopback();
    options.max_per_peer = 100;
    options.max_connections = 200;
    let config = Config::new(Uuid::new_v4([7; 16]));
    let (_, serving) = serve(listener, Registry::new(config).unwrap(), options);
    tokio::spawn(serving);
    let client = Client::new(|to| to.ip().is_loopback()).with_loopback();
    let net = Arc::new(Network::new(client));
    let node = |name: String, sender: bool, refuses: bool| {
        let net = net.clone();
        async move {
            let kind = mock::Kind {
                name,
                receivers: u8::from(!sender),
                sender,
                refuses,
            };
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let node = mock::Node::start(listener, &kind);
            node.register(registry, net);
            node
        }
    };
    let stage = node("Stage".into(), true, false).await;
    let mut amps = Vec::new();
    for n in 1..=5 {
        amps.push(node(format!("Amp {n}"), false, n == 3).await);
    }
    // All six are there before anybody looks.
    let h = Hall {
        registry,
        stage,
        amps,
    };
    for _ in 0..100 {
        let (out, _) = h.run(&["list"], "").await;
        if out.matches("receiver ").count() == 5 && out.contains("sender ") {
            return h;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("they never registered");
}

impl Hall {
    /// Runs the program: what it printed, and whether it says all is done.
    async fn run(&self, command: &[&str], input: &str) -> (String, bool) {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_anyway-nmos-control"))
            .args(["--this-machine", "--registry", &self.registry.to_string()])
            .args(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).await.unwrap();
        drop(stdin);
        let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output());
        let out = out.await.expect("it ends").unwrap();
        let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
        (text, out.status.success())
    }

    fn on(&self) -> Vec<bool> {
        let is = |n: &mock::Node| n.plays(0) == Some(self.stage.sender);
        self.amps.iter().map(is).collect()
    }
}

const ONE_REFUSED: [bool; 5] = [true, true, false, true, true];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn five_are_held_and_taken_and_the_one_that_refused_is_named() {
    let h = hall().await;
    let holds: String = (1..=5)
        .map(|n| format!("hold \"Amp {n}/In 1\" Mic\n"))
        .collect();
    let (out, good) = h.run(&[], &format!("{holds}held\n")).await;
    println!("{out}");
    assert!(good, "holding is no failure");
    assert!(out
        .contains("held: \"In 1\" on \"Amp 1\" from \"Mic\" on \"Stage\"\n1 held, nothing sent\n"));
    assert!(out.ends_with("5 held\n5 held, not sent\n"), "{out}");
    assert_eq!(h.on(), [false; 5], "nothing was sent");

    let (out, good) = h.run(&[], &format!("{holds}take now\n")).await;
    println!("{out}");
    assert!(!good, "one was not done");
    assert_eq!(h.on(), ONE_REFUSED);
    let report = &out[out.find("4 of 5 done").expect("the report")..];
    let lines: Vec<&str> = report.lines().collect();
    let refused = &h.amps[2];
    assert_eq!(lines[0], "4 of 5 done, 1 not done");
    let is = format!(
        "not done: receiver {} at {}: ",
        refused.receivers[0], refused.at
    );
    assert!(lines[1].starts_with(&is), "{out}");
    assert!(lines[1].contains("locked by the front panel"), "{out}");
    assert_eq!(report.matches("\ndone: receiver ").count(), 4);
    assert!(report.contains(&format!(
        "({} is \"In 1\" on \"Amp 3\")",
        refused.receivers[0]
    )));

    // One by its ID, and off; an undo puts back what the last one did.
    let id = h.amps[0].receivers[0];
    let (out, good) = h.run(&[], &format!("disconnect {id}\n")).await;
    assert!(good && out.contains("1 of 1 done"), "{out}");
    assert_eq!(h.on(), [false, true, false, true, true]);
    let (out, good) = h.run(&[], &format!("connect {id} Mic\nundo\n")).await;
    assert!(good, "{out}");
    assert_eq!(h.on(), [false, true, false, true, true]);
    assert!(out.contains("1 of 1 done"), "{out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_take_at_a_time_switches_then_and_what_cannot_be_is_said() {
    let h = hall().await;
    let hold = "hold \"Amp 1/In 1\" Mic\nhold \"Amp 2/In 1\" Mic\n";
    let watch = async {
        // Not one of them before its time.
        let from = std::time::Instant::now();
        while h.on() == [false; 5] {
            assert!(from.elapsed() < Duration::from_secs(30), "never");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        h.on()
    };
    let input = format!("{hold}take 1.5\n");
    let ((out, good), on) = tokio::join!(h.run(&[], &input), watch);
    println!("{out}");
    assert!(good && out.contains("2 of 2 done"), "{out}");
    assert_eq!(on, [true, true, false, false, false], "together");

    // What a person may get wrong.
    for (command, words) in [
        (
            &["connect", "In 1", "Mic"][..],
            "5 receivers are called \"In 1\": give an ID: ",
        ),
        (
            &["connect", "Amp 9/In 1", "Mic"],
            "no receiver is called \"Amp 9/In 1\"",
        ),
        (
            &["connect", "Amp 1/In 1", "Drums"],
            "no sender is called \"Drums\"",
        ),
        (&["take", "now"], "nothing is held"),
        (&["take"], "no such command: take"),
        (&["take", "0"], "take in more than 0"),
        (&["undo"], "nothing to undo"),
    ] {
        let (out, good) = h.run(command, "").await;
        assert!(!good && out.contains(words), "{command:?}: {out}");
    }
    // A list, and what plays by the registry's word.
    let (out, good) = h.run(&["list"], "").await;
    assert!(good);
    assert!(
        out.starts_with(&format!("registry {}: read, live\n", h.registry)),
        "{out}"
    );
    assert!(out.contains("\"Mic\" on \"Stage\"\n"), "{out}");
    assert!(
        out.contains("\"In 1\" on \"Amp 1\": \"Mic\" on \"Stage\"\n"),
        "{out}"
    );
    assert!(out.contains("\"In 1\" on \"Amp 5\": off\n"), "{out}");
    // Changes as they come.
    let id = h.amps[4].receivers[0];
    let change = async {
        tokio::time::sleep(Duration::from_millis(800)).await;
        h.run(&["connect", &id.to_string(), "Mic"], "").await
    };
    let ((out, _), _) = tokio::join!(h.run(&["watch", "3"], ""), change);
    let line = format!("changed: receiver {id} \"In 1\": \"Mic\" on \"Stage\"");
    assert!(out.contains(&line), "{out}");
}
