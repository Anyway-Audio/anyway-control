// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-12 messages: the first byte picks the session's access, the rest is
//! split at line feeds into messages from one controller. Each is answered
//! once, first, with a message the specification knows; the answer is
//! bounded; and a session that may only read changes nothing.

#![no_main]

use std::time::Duration;

use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::ncp::monitor::{Observation, Reading};
use anyway_control_nmos::ncp::{Access, Config, Device, Direction, Host, Monitored};
use libfuzzer_sys::fuzz_target;
use serde_json::Value;

struct Labels {
    allowed: bool,
}

impl Host for Labels {
    fn keep_label(&mut self, path: &[String], label: Option<&str>) -> Result<(), String> {
        assert!(self.allowed, "a label was set with no right to");
        assert!(path[0] == "root" && label.is_none_or(|l| l.len() <= 255));
        Ok(())
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&first, rest)) = data.split_first() else {
        return;
    };
    let access = [Access::Read, Access::Operate, Access::Administer][usize::from(first % 3)];
    let id = |n: u8| Uuid::new_v4([n; 16]);
    let mut device = Device::new(Config::default(), "Desk");
    device.set_monitors(&[
        Monitored {
            id: id(1),
            direction: Direction::Receiver,
            label: "Out 1-2".into(),
        },
        Monitored {
            id: id(2),
            direction: Direction::Sender,
            label: "Main".into(),
        },
    ]);
    let session = device.connect();
    let mut host = Labels {
        allowed: access == Access::Administer,
    };
    let seen = Observation {
        active: true,
        activation: 1,
        taken: 1,
        alive: 0,
        link: Reading::Healthy,
        connection: Reading::Unhealthy("no packets".into()),
        synchronization: Reading::NotUsed,
        source: None,
        stream: Reading::NotMeasured("no packets".into()),
        lost: vec![],
        late: vec![],
    };
    for (i, message) in rest.split(|&b| b == b'\n').take(16).enumerate() {
        let text = String::from_utf8_lossy(message);
        device.receive(session, &text, access, &mut host);
        let out = device.take_outgoing();
        assert!(!out.is_empty(), "no answer");
        for (n, (to, text)) in out.iter().enumerate() {
            assert_eq!(*to, session);
            assert!(text.len() <= 330_000, "{}", text.len());
            let v: Value = serde_json::from_str(text).expect("JSON");
            let kind = v["messageType"].as_u64();
            assert!(
                matches!((n, kind), (0, Some(1 | 4 | 5)) | (1.., Some(2))),
                "{n}: {kind:?}"
            );
        }
        let at = Duration::from_secs(i as u64);
        device.observe(Direction::Receiver, id(1), &seen, at);
        device.take_outgoing();
        let m = device.monitor(Direction::Receiver, id(1)).unwrap();
        if access == Access::Read {
            assert_eq!(m.property(3, 3), Some(3.into()));
            assert_eq!(m.property(4, 14), Some(true.into()));
        }
        assert!(m.overall() >= 1, "active");
    }
});
