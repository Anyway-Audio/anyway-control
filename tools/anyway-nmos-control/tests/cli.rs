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
    /// Where the program keeps what an undo needs.
    folder: std::path::PathBuf,
}

impl Drop for Hall {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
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
                // (The first: taken off, it goes on showing what it had.)
                sticky: true,
                allow: Vec::new(),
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
        folder: std::env::temp_dir().join(format!("anyway-nmos-cli-{}", registry.port())),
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
        let mut child = self.spawn(command);
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).await.unwrap();
        drop(stdin);
        let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output());
        let out = out.await.expect("it ends").unwrap();
        let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
        (text, out.status.success())
    }

    fn spawn(&self, command: &[&str]) -> tokio::process::Child {
        let mut program = tokio::process::Command::new(env!("CARGO_BIN_EXE_anyway-nmos-control"));
        #[cfg(unix)]
        // SAFETY: between fork and exec only `signal` is called, which is
        // async-signal-safe, with a signal and a handler that exist.
        #[allow(unsafe_code)]
        unsafe {
            // A closed terminal ends it, also where the tests were started by
            // `nohup`, which has it ignored in all that they start.
            program.pre_exec(|| {
                libc::signal(libc::SIGHUP, libc::SIG_DFL);
                Ok(())
            });
        }
        program
            .args(["--this-machine", "--registry", &self.registry.to_string()])
            .arg("--undo-folder")
            .arg(&self.folder)
            .args(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    fn files(&self) -> usize {
        std::fs::read_dir(&self.folder).map_or(0, |d| d.count())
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
    assert!(out.contains("held: In 1 on Amp 1: Mic from Stage (now off)\n1 held, nothing sent\n"));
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
    assert!(lines[1].starts_with("not done: In 1 on Amp 3: "), "{out}");
    assert!(lines[1].contains("locked by the front panel"), "{out}");
    let behind = format!("[receiver {} at {}]", refused.receivers[0], refused.at);
    assert!(lines[1].ends_with(&behind), "{out}");
    let done = report.matches(": now Mic from Stage (was off) [receiver ");
    assert_eq!(done.count(), 4, "{out}");

    // One by its ID, and off; an undo puts back what the last one did.
    let id = h.amps[0].receivers[0];
    let (out, good) = h.run(&[], &format!("disconnect {id}\n")).await;
    assert!(good && out.contains("1 of 1 done"), "{out}");
    assert_eq!(h.on(), [false, true, false, true, true]);
    let (out, good) = h.run(&[], &format!("connect {id} Mic\nundo\n")).await;
    println!("{out}");
    assert!(good, "{out}");
    assert_eq!(h.on(), [false, true, false, true, true]);
    assert!(out.contains("In 1 on Amp 1: now Mic from Stage (was off)"));
    assert!(out.contains("In 1 on Amp 1: now off (was Mic from Stage) [receiver "));
    assert_eq!(h.files(), 0, "nothing is left to undo");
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

/// Reads what the program prints until a line has these words.
#[cfg(unix)]
async fn until(
    lines: &mut tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    words: &str,
) -> String {
    let mut all = String::new();
    let read = async {
        while let Some(line) = lines.next_line().await.unwrap() {
            all += &line;
            all += "\n";
            if line.contains(words) {
                return true;
            }
        }
        false
    };
    let found = tokio::time::timeout(Duration::from_secs(30), read).await;
    assert_eq!(found, Ok(true), "no \"{words}\" in: {all}");
    all
}

#[cfg(unix)]
fn ctrl_c(child: &tokio::process::Child) {
    let pid = child.id().unwrap().to_string();
    let done = std::process::Command::new("kill")
        .args(["-INT", &pid])
        .status();
    assert!(done.unwrap().success());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_cancels_what_is_not_due_and_a_new_run_can_undo() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let h = hall().await;
    let hold =
        b"hold \"Amp 1/In 1\" Mic\nhold \"Amp 2/In 1\" Mic\ntake 5\nconnect \"Amp 4/In 1\" Mic\n";
    let begin = || async {
        let mut child = h.spawn(&[]);
        // (Its input stays open: that must not keep it.)
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(hold).await.unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        until(&mut lines, "Ctrl-C cancels").await;
        assert_eq!(h.files(), 1, "written before anything is sent");
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        (child, lines, stdin)
    };
    let ends = |mut child: tokio::process::Child| async move {
        let end = tokio::time::timeout(Duration::from_secs(5), child.wait());
        end.await.expect("it ends").unwrap()
    };

    // One Ctrl-C: each cancel is said, nothing switches, the rest of the
    // commands is not done.
    let (child, mut lines, _stdin) = begin().await;
    ctrl_c(&child);
    let out = until(&mut lines, "2 of 2 done").await
        + &until(&mut lines, "cancelled: ").await
        + &until(&mut lines, "cancelled: ").await;
    println!("{out}");
    assert!(out.contains("0 of 2 done, 2 waiting\nnot over: In 1 on Amp "));
    for amp in [1, 2] {
        assert!(out.contains(&format!(
            "cancelled: In 1 on Amp {amp}: keeps off [receiver "
        )));
    }
    assert!(!ends(child).await.success());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(h.on(), [false; 5], "nothing switched");
    let (out, good) = h.run(&["undo", "yes"], "").await;
    assert!(!good && out.contains("nothing to undo"), "{out}");

    // Killed: a new run cancels it by its file.
    let (mut child, _lines, _stdin) = begin().await;
    child.kill().await.unwrap();
    let (out, good) = h.run(&["undo", "yes"], "").await;
    println!("{out}");
    assert!(good, "{out}");
    assert_eq!(out.matches("cancelled: In 1 on Amp ").count(), 2, "{out}");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(h.on(), [false; 5], "nothing switched");
    assert_eq!(h.files(), 0);

    // Without a yes the take is named, and nothing is done.
    let (mut child, _lines, _stdin) = begin().await;
    child.kill().await.unwrap();
    let (out, good) = h.run(&["undo"], "").await;
    println!("{out}");
    assert!(!good && out.contains("the last take was made in another run of this program, "));
    assert!(out.contains("  In 1 on Amp 1: Mic from Stage (was off)\n"));
    assert!(out.contains("to undo it: undo yes") && !out.contains("cancelled"));
    assert_eq!(h.files(), 1);
    let (_, good) = h.run(&["undo", "yes"], "").await;
    assert!(good);

    // Killed, and switched since: a new run puts it back. But for the one
    // that somebody else has changed.
    let (mut child, _lines, _stdin) = begin().await;
    child.kill().await.unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(h.on(), [true, true, false, false, false]);
    h.amps[1].is_set_by_another();
    let (out, good) = h.run(&["undo", "yes"], "").await;
    println!("{out}");
    assert!(!good, "one was left as it is");
    assert!(out.contains("left as it is: In 1 on Amp 2: somebody else has changed it since"));
    // (It was never used before. Off is off, though it goes on showing the
    // file and the group.)
    assert!(out.contains(
        "In 1 on Amp 1: now off (was Mic from Stage); still set there, of no effect while it is \
         off: the transport file, the group 239.69."
    ));
    assert!(!h.on()[0]);
    assert_eq!(h.files(), 0);
}

/// The terminal is closed, or the program is told to end: it ends, what is on
/// the devices is on them, and a new run undoes it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_terminal_leaves_what_an_undo_needs() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let h = hall().await;
    for signal in ["-HUP", "-TERM"] {
        let mut child = h.spawn(&[]);
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(b"hold \"Amp 1/In 1\" Mic\ntake 6\n")
            .await
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        until(&mut lines, "Ctrl-C cancels").await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let pid = child.id().unwrap().to_string();
        let done = std::process::Command::new("kill")
            .args([signal, &pid])
            .status();
        assert!(done.unwrap().success());
        let end = tokio::time::timeout(Duration::from_secs(3), child.wait());
        assert!(!end.await.expect("it ends").unwrap().success());
        let (out, good) = h.run(&["undo", "yes"], "").await;
        assert!(
            good && out.contains("cancelled: In 1 on Amp 1: keeps off"),
            "{out}"
        );
    }
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(h.on(), [false; 5], "nothing switched");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_ends_a_watch() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let h = hall().await;
    for command in [&["watch"][..], &["watch", "60"]] {
        let mut child = h.spawn(command);
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        until(&mut lines, "read, live").await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        ctrl_c(&child);
        let end = tokio::time::timeout(Duration::from_secs(5), child.wait());
        assert!(end.await.expect("one is enough").unwrap().success());
    }
}

/// And whatever hangs in it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_ctrl_c_ends_it_whatever_hangs() {
    let h = hall().await;
    let mut child = h.spawn(&[]);
    let mut stdin = child.stdin.take().unwrap();
    // Nobody reads what it prints: once the pipe is full it hangs there, in
    // the middle of a command, with the lock of its output held.
    let much = "help\n".repeat(200);
    let _ = tokio::time::timeout(Duration::from_secs(3), stdin.write_all(much.as_bytes())).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    ctrl_c(&child);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(child.try_wait().unwrap().is_none(), "it does hang");
    ctrl_c(&child);
    let end = tokio::time::timeout(Duration::from_secs(6), child.wait());
    assert!(!end.await.expect("it ends").unwrap().success());
}

/// A second Ctrl-C ends it at once: with the devices held up, so that no
/// cancel is answered.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_ctrl_c_ends_it_and_says_what_is_still_to_happen() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let h = hall().await;
    let mut child = h.spawn(&[]);
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(b"hold \"Amp 1/In 1\" Mic\ntake 25\n")
        .await
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    until(&mut lines, "Ctrl-C cancels").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    h.amps[0].holds_up(Duration::from_secs(6));
    ctrl_c(&child);
    until(&mut lines, "cancelling 1").await;
    ctrl_c(&child);
    let from = std::time::Instant::now();
    let out = until(&mut lines, "still set to happen: ").await + &until(&mut lines, "ended").await;
    println!("{out}");
    assert!(out.contains("still set to happen: In 1 on Amp 1: Mic from Stage in "));
    let end = tokio::time::timeout(Duration::from_secs(5), child.wait());
    assert!(!end.await.expect("it ends").unwrap().success());
    // (The device would keep it waiting for 5 s; and the machine may be busy.)
    let took = from.elapsed();
    assert!(took < Duration::from_secs(3), "at once, not after {took:?}");
    assert_eq!(h.files(), 1, "and can be cancelled by a new run");
}

/// An address that nothing listens on, for a test of "unreachable". Keep
/// the first of the pair until the test ends.
///
/// Elsewhere than on macOS: a socket bound there and kept bound, and never
/// listening, for as long as the returned socket lives. A port bound and let
/// go can be given to another test's server before the connect (the test then
/// sees a device); a socket that is bound and does not listen refuses the
/// connect as a free port does.
///
/// On macOS a connect to such a socket is not refused: it waits for 7.8 s and
/// times out, so there the port is one that was free a moment ago (a new one
/// is tried when a connect to it is not refused at once, because another test
/// has taken it meanwhile), and the first of the pair is `None`.
fn nobody_there() -> (Option<tokio::net::TcpSocket>, std::net::SocketAddr) {
    if cfg!(target_os = "macos") {
        for _ in 0..50 {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .expect("a free port")
                .local_addr()
                .expect("a bound address")
                .port();
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            let refused =
                std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500))
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused);
            if refused {
                return (None, addr);
            }
        }
        panic!("no port that refuses a connect");
    }
    let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .expect("a free port");
    let addr = socket.local_addr().expect("a bound address");
    (Some(socket), addr)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_registry_that_is_down_is_said_and_no_undo_file_no_change() {
    // Nobody listens there, and no other test is given the port.
    let (_nobody, down) = nobody_there();
    let mut h = hall().await;
    let up = std::mem::replace(&mut h.registry, down);
    let id = h.amps[0].receivers[0].to_string();
    for command in [&["connect", &id, "Mic"][..], &["list"]] {
        let (out, good) = h.run(command, "").await;
        println!("{out}");
        assert!(!good && out.contains(&format!("registry {down} is out of reach")));
        assert!(!out.contains("no receiver has the ID"));
    }
    // Where the undo cannot be written, nothing is sent.
    h.registry = up;
    let folder = std::mem::replace(&mut h.folder, std::env::current_exe().unwrap());
    let (out, good) = h.run(&["connect", &id, "Mic"], "").await;
    h.folder = folder;
    assert!(
        !good && out.contains("nothing was sent: what an undo needs"),
        "{out}"
    );
    assert_eq!(h.on(), [false; 5]);
}
