// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A body is read in the form its schema has and in no other that serde
//! would take: a name is text, an object is an object.

use anyway_control_nmos::is05::{parse_bulk, ReceiverPatch, SenderPatch};

/// The answer's status, 200 for a body that is taken.
fn code<T>(r: Result<T, anyway_control_nmos::is05::NmosError>) -> u16 {
    r.map_or_else(|e| e.code, |_| 200)
}

#[test]
fn a_mode_is_text_or_null() {
    for (mode, want) in [
        (r#""activate_immediate""#, 200),
        ("null", 200),
        (r#"{"activate_immediate":null}"#, 400),
        (r#"{"activate_immediate":[]}"#, 400),
        (r#"["activate_immediate"]"#, 400),
        (r#""Immediate""#, 400),
        ("0", 400),
        ("true", 400),
    ] {
        let body = format!(r#"{{"activation":{{"mode":{mode}}}}}"#);
        assert_eq!(
            code(SenderPatch::from_json(body.as_bytes())),
            want,
            "{body}"
        );
        assert_eq!(
            code(ReceiverPatch::from_json(body.as_bytes())),
            want,
            "{body}"
        );
        let v = serde_json::from_str(&body).unwrap();
        assert_eq!(code(SenderPatch::from_value(v)), want, "{body}");
    }
}

#[test]
fn an_object_is_not_given_as_a_list() {
    for body in [
        r#"[null,true]"#,
        r#"[null,true,["activate_immediate",null],null]"#,
        r#"{"activation":["activate_immediate",null]}"#,
        r#"{"transport_params":[["auto"]]}"#,
        r#"{"transport_params":[[]]}"#,
    ] {
        assert_eq!(code(SenderPatch::from_json(body.as_bytes())), 400, "{body}");
        assert_eq!(
            code(ReceiverPatch::from_json(body.as_bytes())),
            400,
            "{body}"
        );
    }
    let file = br#"{"transport_file":["v=0","application/sdp"]}"#;
    assert_eq!(code(ReceiverPatch::from_json(file)), 400);
    let id = "35157548-6b1d-5941-a81f-b7c1246864d1";
    let good = format!(r#"[{{"id":"{id}","params":{{}}}}]"#);
    assert_eq!(parse_bulk(good.as_bytes()).unwrap().len(), 1);
    let list = format!(r#"[["{id}",{{}}]]"#);
    assert_eq!(code(parse_bulk(list.as_bytes())), 400);
}
