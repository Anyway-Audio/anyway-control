// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Requests to the Channel Mapping API (IS-08), one a line: any text as
//! the body of `POST /map/activations`, or, after `!`, as a path asked
//! with GET and DELETE. The status is one the API has; a refused request
//! changes nothing; a map the API made meets every constraint; and what is
//! pending stays bounded.

#![no_main]

use anyway_control_nmos::api::{Cors, Request};
use anyway_control_nmos::is05::NmosError;
use anyway_control_nmos::is08::{
    Action, ChannelMapping, Input, InputCaps, Io, MapFace, Output, Parent, Route, MAX_PENDING,
};
use anyway_control_nmos::{TaiTime, Uuid};
use libfuzzer_sys::fuzz_target;

struct Device {
    io: Io,
    changes: usize,
}

impl MapFace for Device {
    fn io(&mut self) -> Io {
        self.io.clone()
    }

    fn apply(&mut self, action: &Action, due: TaiTime) -> Result<TaiTime, NmosError> {
        let mut whole = Action::new();
        for (o, c, e) in action.entries() {
            self.io.outputs.get_mut(o).unwrap().map[c as usize] = e.cloned();
        }
        // The Outputs changed, as they now are, are maps the API takes.
        for o in action.outputs() {
            for (c, e) in self.io.outputs[o].map.iter().enumerate() {
                if e.is_some() {
                    whole = whole.with(o, c as u32, e.clone());
                }
            }
        }
        assert_eq!(self.io.check(&whole), Ok(()));
        self.changes += 1;
        Ok(due)
    }
}

fn device() -> Device {
    let input = |channels: usize, reordering, block_size| Input {
        name: "In".into(),
        description: String::new(),
        parent: Parent::None,
        channels: vec!["Ch".into(); channels],
        caps: InputCaps {
            reordering,
            block_size,
        },
    };
    let output = |channels: usize, routable_inputs| Output {
        name: "Out".into(),
        description: String::new(),
        source_id: None,
        channels: vec!["Ch".into(); channels],
        routable_inputs,
        map: vec![None; channels],
    };
    let mut picky = output(1, Some(vec![Some("a".to_string())]));
    picky.map[0] = Some(Route::new("a", 0));
    Device {
        io: Io {
            inputs: [
                ("a", input(4, true, 1)),
                ("b", input(4, false, 1)),
                ("c", input(4, true, 2)),
                ("d", input(4, false, 2)),
            ]
            .map(|(k, v)| (k.to_string(), v))
            .into(),
            outputs: [("x", output(4, None)), ("y", output(4, None)), ("z", picky)]
                .map(|(k, v)| (k.to_string(), v))
                .into(),
        },
        changes: 0,
    }
}

fuzz_target!(|data: &[u8]| {
    let mut dev = device();
    let mut api = ChannelMapping::new(Uuid::new_v4([3; 16]), Cors::default());
    let mut now = TaiTime::new(1_000, 0).unwrap();
    for line in data.split(|b| *b == b'\n').take(100) {
        let before = (dev.io.clone(), dev.changes);
        let mut ask = |method: &str, target: &str, body: Option<&[u8]>| {
            let mut req = Request::new(method, target).with_host("192.0.2.1");
            if let Some(b) = body {
                req = req.with_json(b);
            }
            api.handle(&req, now, &mut dev).status
        };
        if let Some(path) = line.strip_prefix(b"!") {
            let Ok(path) = std::str::from_utf8(path) else {
                continue;
            };
            let target = format!("/x-nmos/channelmapping/{path}");
            assert!(matches!(ask("GET", &target, None), 200 | 404));
            assert!(matches!(ask("DELETE", &target, None), 204 | 404 | 405));
            assert_eq!((&dev.io, dev.changes), (&before.0, before.1));
            continue;
        }
        let status = ask(
            "POST",
            "/x-nmos/channelmapping/v1.0/map/activations",
            Some(line),
        );
        assert!(matches!(status, 200 | 202 | 400 | 423 | 503), "{status}");
        assert_eq!(dev.changes, before.1 + usize::from(status == 200));
        if status != 200 {
            assert_eq!(dev.io, before.0);
        }
        assert!(api.pending() <= MAX_PENDING);
        now = now.checked_add(TaiTime::new(1, 0).unwrap()).unwrap();
        api.poll(now, &mut dev);
    }
});
