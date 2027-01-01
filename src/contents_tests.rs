use std::path::Path;

use serde_json::{json, Value};

use super::*;

const DOOR: &str = r#"{
    "schemaVersion": 1, "typeKind": "trait", "id": "door-1", "name": "Door", "displayName": "Door",
    "methods": [
        {"name": "open", "note": "kept", "signature": {
            "params": [{"name": "speed", "type": {"kind": "Primitive", "name": "f64"}}],
            "return": {"kind": "Primitive", "name": "bool"}}}
    ],
    "meta": {}
}"#;

fn run(root: &Path, current: &str, new: &Value) -> Result<AssetChecked, String> {
    let path = root.join("door.trait.json");
    check_contents(&AssetCheck {
        project_root: root,
        path: &path,
        current,
        contents: &new.to_string(),
    })
}

fn door() -> Value {
    serde_json::from_str(DOOR).expect("JSON")
}

fn method(name: &str) -> Value {
    json!({"name": name, "signature": {"params": [], "return": {"kind": "Primitive", "name": "()"}}})
}

#[test]
fn the_id_and_unknown_fields_are_kept() {
    let dir = tempfile::tempdir().expect("a folder");
    let mut new = door();
    new.as_object_mut().expect("object").remove("id");
    new["methods"][0]
        .as_object_mut()
        .expect("object")
        .remove("note");
    new["methods"]
        .as_array_mut()
        .expect("list")
        .push(method("close"));
    let checked = run(dir.path(), DOOR, &new).expect("accepted");
    let written: Value = serde_json::from_str(&checked.text).expect("JSON");
    assert_eq!(written["id"], "door-1");
    assert_eq!(written["methods"][0]["note"], "kept");
    assert!(checked
        .warnings
        .iter()
        .any(|w| w.contains("`close` is new")));
}

#[test]
fn what_is_wrong_is_refused_and_named() {
    let dir = tempfile::tempdir().expect("a folder");
    let refused = |change: &dyn Fn(&mut Value), at: &str| {
        let mut new = door();
        change(&mut new);
        let error = run(dir.path(), DOOR, &new).expect_err("refused");
        assert!(error.starts_with(at), "{error}");
    };
    refused(&|v| v["name"] = json!("1 door"), "name:");
    refused(&|v| v["id"] = json!("other"), "id:");
    refused(&|v| v["displayName"] = json!(""), "displayName:");
    refused(&|v| v["colour"] = json!("red"), "colour:");
    refused(
        &|v| {
            v["methods"]
                .as_array_mut()
                .expect("list")
                .push(method("open"))
        },
        "methods[1].name:",
    );
    refused(
        &|v| v["methods"][0]["signature"]["return"] = json!({"kind": "Primitive", "name": "bol"}),
        "methods[0].signature.return:",
    );
    refused(
        &|v| v["supertraits"] = json!(["nothing"]),
        "supertraits[0]:",
    );
    refused(&|v| v["supertraits"] = json!(["door-1"]), "supertraits[0]:");
}

#[test]
fn a_newer_file_is_not_replaced() {
    let dir = tempfile::tempdir().expect("a folder");
    let newer = DOOR.replace("\"schemaVersion\": 1", "\"schemaVersion\": 2");
    assert!(run(dir.path(), &newer, &door()).is_err());
}

#[test]
fn an_old_file_can_be_sent_back_as_it_was_read() {
    let dir = tempfile::tempdir().expect("a folder");
    let old = r#"{"name": "Door", "display_name": "A door", "visibility": "public",
        "methods": [], "meta": {"builtin": false}}"#;
    let mut new: Value = serde_json::from_str(old).expect("JSON");
    new["description"] = json!("Opens");
    let checked = run(dir.path(), old, &new).expect("accepted");
    let written: Value = serde_json::from_str(&checked.text).expect("JSON");
    assert_eq!(written["displayName"], "A door");
    assert_eq!(written["meta"], json!({"builtin": false}));

    new.as_object_mut().expect("object").remove("meta");
    run(dir.path(), old, &new).expect("meta left out is kept");
}
