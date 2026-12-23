// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Another maker's Device as a controller reads it (IS-08): the first line
//! its `/io`, the second its `/map/active`, the third its answer to a map.
//! What is kept is bounded, and a click on any of its columns ends.

#![no_main]

use anyway_control_nmos::is08::client::{
    columns, read_active, read_io, Click, ReceiverState, Step, Wanted, MAX_CHANNELS, MAX_ENDS,
    MAX_TEXT,
};
use anyway_control_nmos::Uuid;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut lines = data.splitn(3, |b| *b == b'\n');
    let Ok(mut io) = read_io(lines.next().unwrap_or_default()) else {
        return;
    };
    let _ = read_active(lines.next().unwrap_or_default(), &mut io);
    let answer = lines.next().unwrap_or_default();
    assert!(io.inputs.len() <= MAX_ENDS && io.outputs.len() <= MAX_ENDS);
    assert!(io.outputs.values().map(|o| o.channels.len()).sum::<usize>() <= MAX_CHANNELS);
    assert!(io.outputs.values().all(|o| o.map.len() == o.channels.len()));
    for l in io.inputs.values().flat_map(|i| &i.channels) {
        assert!(l.chars().count() <= MAX_TEXT && !l.chars().any(char::is_control));
    }
    // The Receiver the seeds name.
    let id: Uuid = "5a5a5a5a-0000-4000-8000-000000000001".parse().unwrap();
    let mut rx = [ReceiverState {
        id,
        active: false,
        stream: None,
        source: None,
    }];
    let all = columns(&io, &rx, &[]);
    for (n, c) in all.channels.iter().take(8).enumerate() {
        rx[0].active = false;
        rx[0].stream = None;
        let wanted = Wanted {
            output: c.output.clone(),
            at: c.channel,
            from: (n != 7).then(|| ("PGM".into(), n as u32)),
        };
        let mut click = Click::new(wanted, &io, &rx);
        let mut steps = 0;
        loop {
            steps += 1;
            assert!(steps < 8, "a click that does not end");
            match click.step() {
                Step::Connect(_) => {
                    rx[0].active = true;
                    rx[0].stream = Some("PGM".into());
                    click.connected(Ok(()));
                }
                Step::Read => click.device(Ok((&io, &rx))),
                Step::Map(_) if answer.is_empty() => click.mapped(Some((200, b"{}"))),
                Step::Map(_) => click.mapped(Some((400, answer))),
                Step::Disconnect(_) => click.disconnected(true),
                Step::Done(r) => {
                other => panic!("{other:?}"),
                    if let Err(f) = r {
                        assert!(f.why.to_string().chars().count() < 400);
                    }
                    break;
                }
            }
        }
    }
});
