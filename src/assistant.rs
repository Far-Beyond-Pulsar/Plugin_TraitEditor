//! What an assistant and other tools need to read and write `.trait.json` files
//! ([`AssetFormat`]): how one is laid out, and what is wrong with one.

use plugin_editor_api::{
    AssetEditor, AssetFile, AssetFormat, AssetProblem, CheckedAsset, ProblemLevel,
};
use serde_json::{json, Value};
use ui_types_common::{TraitAsset, TypeKind, PRIMITIVES, TRAIT_SCHEMA_VERSION};

use crate::editor::{load_type_index_for_asset, tidy, TraitEditor};

/// The format, for the plugin's registrations.
pub(crate) fn format(origin: &'static str) -> AssetFormat {
    AssetFormat {
        origin,
        extension: "trait.json",
        title: "Trait",
        summary: "A set of methods that classes promise to have, so that others can call them \
                  without knowing the class.",
        describe,
        check,
        editor: Some(AssetEditor::of::<TraitEditor>()),
    }
}

/// `asset` as its file holds it.
pub(crate) fn text_of(asset: &TraitAsset) -> Result<String, String> {
    serde_json::to_string_pretty(asset).map_err(|error| error.to_string())
}

// ── How it is laid out ──────────────────────────────────────────────────────

/// One of the plugin's own example files, without what is only its own.
fn example() -> Value {
    let path = "examples/Damageable.trait.json";
    let file = crate::examples::EXAMPLES
        .iter()
        .find(|file| file.path == path);
    let mut example: Value = file
        .and_then(|file| serde_json::from_slice(file.bytes).ok())
        .unwrap_or_default();
    if let Some(fields) = example.as_object_mut() {
        fields.remove("id");
        fields.remove("meta");
    }
    example
}

fn describe() -> String {
    json!({
        "file": {
            "schemaVersion": TRAIT_SCHEMA_VERSION,
            "typeKind": TypeKind::Trait,
            "id": "What Blueprints and other traits know it by. Never change or copy it. Left out, \
                   the file keeps the one it has or gets a new one.",
            "name": "Its name in scripts: letters, digits and _, no digit first.",
            "displayName": "For people.",
            "description": "For people.",
            "supertraits": "A list of traits this one extends, each by its `id` or its file's path \
                            in the project. Who implements this one has their methods too.",
            "methods": "A list.",
            "methods[].name": "As the trait's. Unique in the file.",
            "methods[].signature.params": "A list of { name, type }, in their order.",
            "methods[].signature.return": "A type. `()` returns nothing.",
            "methods[].doc": "For people: what it does.",
            "methods[].defaultBody": "What a class does that does not write its own. Left out: \
                                      every class has to.",
            "meta": "An object of further data, kept as it is.",
        },
        "types": {
            "engine": { "kind": "Primitive", "name": PRIMITIVES },
            "other": { "kind": "Path", "path": "The name or Rust path of a type." },
            "alias": { "kind": "AliasRef", "alias": "The name of one of the project's type aliases." },
        },
        "example": example(),
    })
    .to_string()
}

// ── What is wrong with one ──────────────────────────────────────────────────

/// The fields that a file leaves out when they say nothing.
const OPTIONAL: [&str; 5] = ["id", "description", "supertraits", "doc", "defaultBody"];

/// The first field of `given` that is not in `kept`: one this build does not
/// know.
fn unknown(given: &Value, kept: &Value, at: &str) -> Option<String> {
    let empty = |value: &Value| match value {
        Value::Null => true,
        Value::Array(items) => items.iter().all(|item| item.as_str().is_some_and(blank)),
        Value::String(text) => blank(text),
        _ => false,
    };
    match (given, kept) {
        (Value::Object(given), Value::Object(kept)) => given.iter().find_map(|(name, value)| {
            let at = format!("{at}/{name}");
            match kept.get(name) {
                Some(kept) => unknown(value, kept, &at),
                None if empty(value) && OPTIONAL.contains(&name.as_str()) => None,
                None => Some(at),
            }
        }),
        (Value::Array(given), Value::Array(kept)) => given
            .iter()
            .zip(kept)
            .enumerate()
            .find_map(|(n, (given, kept))| unknown(given, kept, &format!("{at}/{n}"))),
        _ => None,
    }
}

fn blank(text: &str) -> bool {
    text.trim().is_empty()
}

/// The id in the file as it is on disk.
fn held_id(file: &AssetFile) -> Option<String> {
    let text = engine_fs::virtual_fs::read_to_string(&file.path).ok()?;
    let held: Value = serde_json::from_str(&text).ok()?;
    let id = held.get("id")?.as_str()?;
    (!id.trim().is_empty()).then(|| id.to_owned())
}

fn check(file: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let given: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let read = crate::normalize_legacy_trait(given).map_err(|error| error.to_string())?;
    let mut asset: TraitAsset =
        serde_json::from_value(read.clone()).map_err(|error| error.to_string())?;
    if asset.type_kind != TypeKind::Trait {
        let kind = asset.type_kind.as_str();
        return Err(format!("`typeKind` says it is a {kind}, not a trait"));
    }

    if !(asset.meta.is_null() || asset.meta.is_object()) {
        return Err("/meta is no JSON object".to_owned());
    }

    let mut problems = Vec::new();
    let held = held_id(file);
    asset.id = asset.id.filter(|id| !blank(id));
    match (&asset.id, held) {
        // As a save in the editor gives one: a trait is known by it.
        (None, held) => {
            asset.id = held.or_else(|| Some(uuid::Uuid::new_v4().to_string()));
        }
        (Some(id), Some(held)) if *id != held => problems.push(AssetProblem {
            level: ProblemLevel::Warning,
            at: "/id".to_owned(),
            message: format!(
                "The file's id is \"{held}\": what refers to the trait by that would lose it."
            ),
        }),
        _ => {}
    }

    // The checks of the editor's own save.
    let mut asset = tidy(asset)?;
    let index = load_type_index_for_asset(&file.path)?;
    ui_types_common::validate_trait(&asset, &index).map_err(|error| error.to_string())?;
    asset.schema_version = TRAIT_SCHEMA_VERSION;

    let kept = serde_json::to_value(&asset).map_err(|error| error.to_string())?;
    if let Some(at) = unknown(&read, &kept, "") {
        return Err(format!(
            "this version knows no field {at}, and would lose it"
        ));
    }
    Ok(CheckedAsset {
        text: text_of(&asset)?,
        problems,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui::{TestAppContext, VisualTestContext};
    use plugin_editor_api::OpenAssetState;

    use core::prelude::v1::test;

    use super::*;

    /// A folder of its own, gone with the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("trait_assistant_{name}_{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        fn file(&self) -> AssetFile {
            AssetFile {
                project: self.0.clone(),
                path: self.0.join("Door.trait.json"),
                relative: "Door.trait.json".to_owned(),
            }
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn described_example() -> Value {
        let layout: Value = serde_json::from_str(&describe()).unwrap();
        layout["example"].clone()
    }

    #[test]
    fn the_example_works_and_nothing_in_it_is_lost() {
        let folder = Folder::new("example");
        let example = described_example();
        let checked = check(&folder.file(), &example.to_string()).unwrap();
        assert_eq!(checked.problems, []);
        let mut kept: Value = serde_json::from_str(&checked.text).unwrap();
        assert!(kept.as_object_mut().unwrap().remove("id").is_some());
        assert_eq!(
            kept.as_object_mut().unwrap().remove("meta"),
            Some(json!({}))
        );
        assert_eq!(kept, example);
        // What is saved is read as the same again.
        let again = check(&folder.file(), &checked.text).unwrap();
        assert_eq!(again.text, checked.text);
    }

    #[test]
    fn a_wrong_file_is_refused_with_the_reason() {
        let folder = Folder::new("wrong");
        let refused = |change: fn(&mut Value)| {
            let mut value = described_example();
            change(&mut value);
            check(&folder.file(), &value.to_string()).unwrap_err()
        };
        for (why, part) in [
            (refused(|v| v["name"] = json!("9 lives")), "9 lives"),
            (
                refused(|v| v["methods"][1]["name"] = json!("take_damage")),
                "take_damage",
            ),
            (refused(|v| v["typeKind"] = json!("struct")), "struct"),
            (refused(|v| v["schemaVersion"] = json!(99)), "newer"),
            (
                refused(|v| v["methods"][0]["cooldown"] = json!(1)),
                "/methods/0/cooldown",
            ),
            // One that says nothing is not lost in silence either.
            (
                refused(|v| v["methods"][0]["cooldown"] = json!(null)),
                "/methods/0/cooldown",
            ),
            (refused(|v| v["tags"] = json!([])), "/tags"),
            (refused(|v| v["author"] = json!(" ")), "/author"),
            (refused(|v| v["meta"] = json!(["old"])), "/meta"),
            (
                refused(|v| {
                    v["methods"][0]["signature"]["return"] =
                        json!({ "kind": "Primitive", "name": "bool", "unit": "m" })
                }),
                "/methods/0/signature/return/unit",
            ),
        ] {
            assert!(why.contains(part), "{why}");
        }
    }

    #[test]
    fn what_a_file_leaves_out_may_be_empty() {
        let folder = Folder::new("empty");
        let mut value = described_example();
        value["id"] = json!(null);
        value["description"] = json!(" ");
        value["supertraits"] = json!([]);
        value["meta"] = json!(null);
        value["methods"][0]["doc"] = json!("");
        value["methods"][0]["defaultBody"] = json!(null);
        let checked = check(&folder.file(), &value.to_string()).unwrap();
        assert_eq!(checked.problems, []);
    }

    #[test]
    fn the_file_keeps_its_id() {
        let folder = Folder::new("id");
        let file = folder.file();
        let mut value = described_example();
        value["id"] = json!("door");
        std::fs::write(&file.path, value.to_string()).unwrap();
        let checked = check(&file, &described_example().to_string()).unwrap();
        assert!(checked.problems.is_empty() && checked.text.contains("\"door\""));

        value["id"] = json!("window");
        let checked = check(&file, &value.to_string()).unwrap();
        assert!(checked.works());
        assert_eq!(checked.problems[0].at, "/id");
    }

    #[test]
    fn a_trait_that_has_no_id_gets_one() {
        let folder = Folder::new("new_id");
        let file = folder.file();
        let id = |value: &Value| {
            let checked = check(&file, &value.to_string()).unwrap();
            assert_eq!(checked.problems, []);
            let kept: Value = serde_json::from_str(&checked.text).unwrap();
            kept["id"].as_str().unwrap().to_owned()
        };
        let mut value = described_example();
        assert!(value.get("id").is_none());
        // Without a file, and with one that has none either.
        let first = id(&value);
        std::fs::write(&file.path, value.to_string()).unwrap();
        let second = id(&value);
        assert!(!first.is_empty() && !second.is_empty());
        assert_ne!(first, second, "each trait has its own");
        value["id"] = json!(" ");
        assert!(!id(&value).trim().is_empty());

        // The one it got stays.
        value["id"] = json!(first);
        std::fs::write(&file.path, value.to_string()).unwrap();
        assert_eq!(id(&described_example()), first);
    }

    #[gpui::test]
    fn an_open_trait_is_replaced_as_one_step_and_saved(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(ui::init);
        let folder = Folder::new("open");
        let file = folder.file();
        let mut value = described_example();
        value["id"] = json!("door");
        let first = check(&file, &value.to_string()).unwrap().text;
        std::fs::write(&file.path, &first).unwrap();
        let opened = file.path.clone();
        let (editor, cx) =
            cx.add_window_view(move |window, cx| TraitEditor::open(opened, window, cx));

        let tools = format("test").editor.unwrap();
        let look = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            match cx.update(|_, cx| (tools.look)(&file.path, cx)) {
                Some(OpenAssetState::Ready { text, saved, .. }) => (text, saved),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(look(cx), (first.clone(), true));

        // Another order, a method less, and data the form does not show.
        value["methods"].as_array_mut().unwrap().remove(0);
        value["methods"].as_array_mut().unwrap().reverse();
        value["meta"] = json!({ "contractVersion": 2 });
        let next = check(&file, &value.to_string()).unwrap().text;
        cx.update(|_, cx| (tools.replace)(&file.path, &next, cx))
            .unwrap();
        cx.run_until_parked();
        ui_common::document_io::wait_for_writes();
        assert_eq!(look(cx), (next.clone(), true));
        assert_eq!(std::fs::read_to_string(&file.path).unwrap(), next);

        editor.update_in(cx, |editor, window, cx| editor.step(false, window, cx));
        assert_eq!(look(cx), (first, false));
        editor.update_in(cx, |editor, window, cx| editor.step(true, window, cx));
        assert_eq!(look(cx).0, next);
    }
}
