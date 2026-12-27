//! Shared editing of a trait: the drafts as typed, so a half-written type
//! travels like any other text.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::*;
use serde::{Deserialize, Serialize};
use ui::collab::SharedModel;
use ui::input::InputState;

use super::{input_value, MethodDraft, ParameterDraft, TraitEditor};

/// What replicates: everything the form edits (`meta` is not edited).
pub(super) const SHARED_FIELDS: &[&str] = &[
    "name",
    "display_name",
    "description",
    "supertraits",
    "id",
    "methods/**",
];

#[derive(Serialize, Deserialize)]
struct SharedTrait {
    name: String,
    display_name: String,
    description: String,
    supertraits: String,
    id: Option<String>,
    methods: Vec<SharedMethod>,
}

#[derive(Serialize, Deserialize)]
struct SharedMethod {
    id: String,
    name: String,
    return_type: String,
    doc: String,
    default_body: String,
    params: Vec<SharedParameter>,
}

#[derive(Serialize, Deserialize)]
struct SharedParameter {
    id: String,
    name: String,
    type_ref: String,
}

/// The identity of a method or parameter read from the file: the same on
/// every machine that loads the same file.
pub(super) fn loaded_key(name: &str, used: &mut HashSet<String>) -> String {
    let base = format!("n:{name}");
    let mut key = base.clone();
    let mut copy = 1;
    while !used.insert(key.clone()) {
        copy += 1;
        key = format!("{base}#{copy}");
    }
    key
}

fn set_text(input: &Entity<InputState>, text: &str, window: &mut Window, cx: &mut App) {
    if input.read(cx).value().as_ref() != text {
        input.update(cx, |input, cx| {
            input.set_value_silent(text.to_owned(), window, cx)
        });
    }
}

impl TraitEditor {
    fn shared_trait(&self, cx: &App) -> SharedTrait {
        SharedTrait {
            name: input_value(&self.name, cx),
            display_name: input_value(&self.display_name, cx),
            description: input_value(&self.description, cx),
            supertraits: input_value(&self.supertraits, cx),
            id: self.id.clone(),
            methods: self
                .methods
                .iter()
                .map(|method| SharedMethod {
                    id: method.key.clone(),
                    name: input_value(&method.name, cx),
                    return_type: input_value(&method.return_type, cx),
                    doc: input_value(&method.doc, cx),
                    default_body: input_value(&method.default_body, cx),
                    params: method
                        .params
                        .iter()
                        .map(|parameter| SharedParameter {
                            id: parameter.key.clone(),
                            name: input_value(&parameter.name, cx),
                            type_ref: input_value(&parameter.type_ref, cx),
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    /// Show others' carets in the form's inputs.
    pub(super) fn bind_carets(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(share) = &self.share else { return };
        share.caret(&self.name, "name", window, cx);
        share.caret(&self.display_name, "display_name", window, cx);
        share.caret(&self.description, "description", window, cx);
        share.caret(&self.supertraits, "supertraits", window, cx);
        for method in &self.methods {
            let scope = format!("methods/@{}", method.key);
            share.caret(&method.name, &format!("{scope}/name"), window, cx);
            share.caret(
                &method.return_type,
                &format!("{scope}/return_type"),
                window,
                cx,
            );
            share.caret(&method.doc, &format!("{scope}/doc"), window, cx);
            share.caret(
                &method.default_body,
                &format!("{scope}/default_body"),
                window,
                cx,
            );
            for parameter in &method.params {
                let scope = format!("{scope}/params/@{}", parameter.key);
                share.caret(&parameter.name, &format!("{scope}/name"), window, cx);
                share.caret(
                    &parameter.type_ref,
                    &format!("{scope}/type_ref"),
                    window,
                    cx,
                );
            }
        }
    }
}

impl SharedModel for TraitEditor {
    fn shared_file(&self, _cx: &App) -> Option<PathBuf> {
        (!self.is_loading() && self.load_error.is_none()).then(|| self.file_path.clone())
    }

    fn shared_snapshot(&self, cx: &App) -> Option<serde_json::Value> {
        if self.is_loading() || self.load_error.is_some() {
            return None;
        }
        serde_json::to_value(self.shared_trait(cx)).ok()
    }

    fn shared_apply(
        &mut self,
        model: serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_loading() || self.load_error.is_some() {
            return;
        }
        let shared: SharedTrait = match serde_json::from_value(model) {
            Ok(shared) => shared,
            Err(error) => {
                tracing::warn!("trait editor: couldn't take a shared change: {error}");
                return;
            }
        };
        set_text(&self.name, &shared.name, window, cx);
        set_text(&self.display_name, &shared.display_name, window, cx);
        set_text(&self.description, &shared.description, window, cx);
        set_text(&self.supertraits, &shared.supertraits, window, cx);
        self.id = shared.id;

        let mut old: HashMap<String, MethodDraft> = self
            .methods
            .drain(..)
            .map(|method| (method.key.clone(), method))
            .collect();
        for method in shared.methods {
            let mut draft = match old.remove(&method.id) {
                Some(draft) => draft,
                None => MethodDraft::blank(method.id, window, cx),
            };
            set_text(&draft.name, &method.name, window, cx);
            set_text(&draft.return_type, &method.return_type, window, cx);
            set_text(&draft.doc, &method.doc, window, cx);
            set_text(&draft.default_body, &method.default_body, window, cx);
            let mut old_params: HashMap<String, ParameterDraft> = draft
                .params
                .drain(..)
                .map(|parameter| (parameter.key.clone(), parameter))
                .collect();
            for parameter in method.params {
                let input = match old_params.remove(&parameter.id) {
                    Some(input) => input,
                    None => ParameterDraft::blank(parameter.id, window, cx),
                };
                set_text(&input.name, &parameter.name, window, cx);
                set_text(&input.type_ref, &parameter.type_ref, window, cx);
                draft.params.push(input);
            }
            self.methods.push(draft);
        }
        // Others' edits are not saved here yet.
        self.mark_dirty(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{loaded_key, HashSet};

    #[test]
    fn loaded_keys_are_unique_and_repeatable() {
        let keys = || {
            let mut used = HashSet::new();
            ["a", "b", "a"].map(|name| loaded_key(name, &mut used))
        };
        assert_eq!(keys(), ["n:a", "n:b", "n:a#2"]);
        assert_eq!(keys(), keys());
    }
}
