//! What the host's `asset_content_*` tools need to read and replace a
//! `.trait.json`: a description of the format and a check of new contents. The
//! rules are the form's ([`crate::check`]).

use std::collections::HashSet;

use plugin_editor_api::asset_contents::{AssetCheck, AssetChecked, AssetContentRegistration};
use serde_json::{Map, Value};
use ui_types_common::{TraitAsset, TypeKind, TRAIT_SCHEMA_VERSION};

use crate::check::{check_references, check_shape, project_traits};

const TOP_KEYS: [&str; 9] = [
    "schemaVersion",
    "typeKind",
    "id",
    "name",
    "displayName",
    "description",
    "supertraits",
    "methods",
    "meta",
];
const METHOD_KEYS: [&str; 4] = ["name", "signature", "defaultBody", "doc"];
const SIGNATURE_KEYS: [&str; 2] = ["params", "return"];
const PARAM_KEYS: [&str; 2] = ["name", "type"];
const TYPE_KEYS: [&str; 4] = ["kind", "name", "path", "alias"];

/// `origin` is the plugin's.
pub(crate) fn registration(origin: &'static str) -> AssetContentRegistration {
    AssetContentRegistration {
        origin,
        file_type: "trait",
        describe,
        check: check_contents,
        // Nothing holds a list of the traits that a save has to refresh.
        saved: |_| {},
    }
}

fn describe() -> String {
    format!(
        r#"A trait (.trait.json): a set of methods that classes implement. JSON object:
"schemaVersion": {TRAIT_SCHEMA_VERSION}. "typeKind": "trait".
"id": the trait's identity, which classes refer to. Keep it. It cannot be changed.
"name": letters, digits and _, not starting with a digit. No other trait may have it. "displayName": not empty. "description": text, optional.
"supertraits": ids or project paths of traits this one extends, optional. Each must exist, and a trait cannot extend itself.
"methods": a list of {{"name":"open","signature":{{"params":[{{"name":"speed","type":{{"kind":"Primitive","name":"f64"}}}}],"return":{{"kind":"Primitive","name":"bool"}}}},"defaultBody":"optional Rust","doc":"optional"}}.
  Names are used once: methods within the trait, parameters within a method.
  A type is {{"kind":"Primitive","name":...}}, {{"kind":"Path","path":"<a Rust path>"}} (not looked up) or {{"kind":"AliasRef","alias":"<a type alias of the project>"}}. A method that returns nothing returns {{"kind":"Primitive","name":"()"}}.
"meta": keep it as it is.
A removed or renamed method, and a new method without "defaultBody", can stop classes that implement the trait from compiling until they are changed.
A trait that the engine or a plugin brings is read-only."#
    )
}

fn object(text: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(_) => Err("contents: must be a JSON object".to_owned()),
        Err(error) => Err(format!("contents: not valid JSON: {error}")),
    }
}

/// What is given, upgraded as the editor upgrades the file it reads, so that
/// an old file can be sent back as it was read. `meta` is not added: left out,
/// it stays as the file has it.
fn upgraded(new: Map<String, Value>) -> Result<Map<String, Value>, String> {
    let meta_given = new.contains_key("meta");
    let value = crate::normalize_legacy_trait(Value::Object(new))
        .map_err(|error| format!("contents: {error}"))?;
    let Value::Object(mut new) = value else {
        return Err("contents: must be a JSON object".to_owned());
    };
    if !meta_given {
        new.remove("meta");
    }
    Ok(new)
}

/// `text` as the editor reads it.
fn read(text: &str) -> Option<(Map<String, Value>, TraitAsset)> {
    let value = serde_json::from_str::<Value>(text).ok()?;
    let value = crate::normalize_legacy_trait(value).ok()?;
    let object = value.as_object()?.clone();
    let asset = serde_json::from_value(value).ok()?;
    Some((object, asset))
}

/// Keep what `old` holds that this build does not know, and refuse a new field
/// of that kind.
fn keep_unknown(
    new: &mut Map<String, Value>,
    old: Option<&Map<String, Value>>,
    known: &[&str],
    at: &str,
) -> Result<(), String> {
    let unknown = |key: &str| !known.contains(&key);
    if let Some(key) = new
        .keys()
        .find(|key| unknown(key) && !old.is_some_and(|old| old.contains_key(*key)))
    {
        return Err(format!("{at}{key}: there is no such field"));
    }
    for (key, value) in old.into_iter().flatten() {
        if unknown(key) && !new.contains_key(key) {
            new.insert(key.clone(), value.clone());
        }
    }
    Ok(())
}

/// The entry of `old[list]` with the same name as `item`.
fn named<'a>(
    old: Option<&'a Map<String, Value>>,
    list: &str,
    item: &Map<String, Value>,
) -> Option<&'a Map<String, Value>> {
    let name = item.get("name")?;
    old?.get(list)?
        .as_array()?
        .iter()
        .filter_map(Value::as_object)
        .find(|entry| entry.get("name") == Some(name))
}

fn child<'a>(of: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Map<String, Value>> {
    of?.get(key)?.as_object()
}

/// [`keep_unknown`] through the whole file.
fn keep_all_unknown(
    new: &mut Map<String, Value>,
    old: Option<&Map<String, Value>>,
) -> Result<(), String> {
    keep_unknown(new, old, &TOP_KEYS, "")?;
    let Some(Value::Array(methods)) = new.get_mut("methods") else {
        return Ok(());
    };
    for (index, method) in methods.iter_mut().enumerate() {
        let Some(method) = method.as_object_mut() else {
            continue;
        };
        let at = format!("methods[{index}].");
        let before = named(old, "methods", method);
        keep_unknown(method, before, &METHOD_KEYS, &at)?;
        let Some(Value::Object(signature)) = method.get_mut("signature") else {
            continue;
        };
        let at = format!("{at}signature.");
        let before = child(before, "signature");
        keep_unknown(signature, before, &SIGNATURE_KEYS, &at)?;
        if let Some(Value::Object(ty)) = signature.get_mut("return") {
            let before = child(before, "return");
            keep_unknown(ty, before, &TYPE_KEYS, &format!("{at}return."))?;
        }
        let Some(Value::Array(params)) = signature.get_mut("params") else {
            continue;
        };
        for (index, param) in params.iter_mut().enumerate() {
            let Some(param) = param.as_object_mut() else {
                continue;
            };
            let at = format!("{at}params[{index}].");
            let before = named(before, "params", param);
            keep_unknown(param, before, &PARAM_KEYS, &at)?;
            if let Some(Value::Object(ty)) = param.get_mut("type") {
                let before = child(before, "type");
                keep_unknown(ty, before, &TYPE_KEYS, &format!("{at}type."))?;
            }
        }
    }
    Ok(())
}

/// What the change asks of the classes that implement the trait.
fn effects(before: &TraitAsset, new: &TraitAsset) -> Vec<String> {
    let mut out = Vec::new();
    if before.name != new.name {
        out.push(format!(
            "the trait `{}` is now `{}`: code that names it must be changed",
            before.name, new.name
        ));
    }
    let now: HashSet<&str> = new.methods.iter().map(|m| m.name.as_str()).collect();
    for method in &before.methods {
        if !now.contains(method.name.as_str()) {
            out.push(format!(
                "method `{}` is removed or renamed: classes that implement it must be changed",
                method.name
            ));
        }
    }
    for method in &new.methods {
        match before.methods.iter().find(|m| m.name == method.name) {
            None if method.default_body.is_none() => out.push(format!(
                "method `{}` is new and has no default: classes that implement the trait do not compile until they handle it",
                method.name
            )),
            Some(old) if old.signature != method.signature => out.push(format!(
                "method `{}` has a new signature: classes that implement it must be changed",
                method.name
            )),
            _ => {}
        }
    }
    out
}

fn check_contents(check: &AssetCheck<'_>) -> Result<AssetChecked, String> {
    if let Some(mount) = engine_fs::virtual_fs::mount_of(check.path) {
        return Err(format!(
            "this trait is brought by `{mount}` and is read-only; copy it into the project to make your own"
        ));
    }
    for text in [check.current, check.contents] {
        engine_fs::format_version::check_json(
            check.path,
            text.as_bytes(),
            "schemaVersion",
            TRAIT_SCHEMA_VERSION.into(),
        )
        .map_err(|error| error.to_string())?;
    }
    let mut new = upgraded(object(check.contents)?)?;
    let current = read(check.current);
    let old = current
        .as_ref()
        .map(|(object, _)| object.clone())
        .or_else(|| object(check.current).ok());
    let before = current.map(|(_, asset)| asset);
    keep_all_unknown(&mut new, old.as_ref())?;

    // The id: the file's, never another. One that has none gets one, as a save
    // in the editor gives it.
    let kept = before.as_ref().and_then(|b| b.id.clone());
    let given = new.get("id").and_then(Value::as_str);
    let id = match (&kept, given) {
        (Some(kept), Some(given)) if given != kept => {
            return Err(format!(
                "id: keep \"{kept}\"; classes refer to the trait by it"
            ))
        }
        (Some(kept), _) => kept.clone(),
        (None, Some(_)) => {
            return Err("id: leave it out; the editor chooses it".to_owned());
        }
        (None, None) => uuid::Uuid::new_v4().to_string(),
    };
    new.insert("id".into(), Value::String(id));
    let meta = old.as_ref().and_then(|old| old.get("meta"));
    if new
        .get("meta")
        .is_some_and(|given| !given.is_null() && Some(given) != meta)
    {
        return Err("meta: keep it as it is".to_owned());
    }
    new.insert(
        "meta".into(),
        meta.cloned()
            .unwrap_or_else(|| Value::Object(Default::default())),
    );

    let asset: TraitAsset = serde_json::from_value(Value::Object(new.clone()))
        .map_err(|error| format!("contents: {error}"))?;
    if asset.type_kind != TypeKind::Trait {
        return Err("typeKind: must be \"trait\"".to_owned());
    }
    check_shape(&asset).map_err(|refusal| refusal.to_string())?;
    let traits = project_traits(check.project_root);
    check_references(&asset, before.as_ref(), traits.db())
        .map_err(|refusal| refusal.to_string())?;
    // What a save also checks: the project's type names and aliases.
    let index = crate::editor::load_type_index_for_asset(check.path)?;
    ui_types_common::validate_trait(&asset, &index)
        .map_err(|error| format!("contents: {error}"))?;

    let warnings = before
        .as_ref()
        .map_or_else(Vec::new, |before| effects(before, &asset));
    Ok(AssetChecked {
        text: serde_json::to_string_pretty(&Value::Object(new))
            .map_err(|error| error.to_string())?,
        warnings,
    })
}

#[cfg(test)]
#[path = "contents_tests.rs"]
mod tests;
