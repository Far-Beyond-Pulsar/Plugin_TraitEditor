//! Shared editing of a trait: the drafts as typed, so a half-written type
//! travels like any other text.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::*;
use serde::{Deserialize, Serialize};
use ui::collab::SharedModel;
use ui::input::InputState;

use super::{input_value, Field, MethodDraft, ParameterDraft, TraitEditor};

/// What replicates: everything the form edits (`meta` is not edited).
pub(super) const SHARED_FIELDS: &[&str] = &[
    "name",
    "display_name",
    "description",
    "supertraits",
    "id",
    "methods/**",
];

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct SharedTrait {
    pub(super) name: String,
    pub(super) display_name: String,
    pub(super) description: String,
    pub(super) supertraits: String,
    pub(super) id: Option<String>,
    pub(super) methods: Vec<SharedMethod>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct SharedMethod {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) return_type: String,
    pub(super) doc: String,
    pub(super) default_body: String,
    pub(super) params: Vec<SharedParameter>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct SharedParameter {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) type_ref: String,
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

/// How [`TraitEditor::show`] brings a field to its new text.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Show {
    /// In place, keeping the caret: someone else's edit.
    InPlace,
    /// In a new input, so that the field's own undo, which knows only the old
    /// text, does not act on this one.
    Anew,
}

fn set_text(
    input: &mut Entity<InputState>,
    field: Field,
    text: &str,
    how: Show,
    window: &mut Window,
    cx: &mut Context<TraitEditor>,
) {
    if input.read(cx).value().as_ref() == text {
        return;
    }
    match how {
        Show::InPlace => input.update(cx, |input, cx| {
            input.set_value_silent(text.to_owned(), window, cx)
        }),
        Show::Anew => *input = field.input(text, window, cx),
    }
}

impl TraitEditor {
    /// What undo covers: the form without the trait's id, which a save gives
    /// and nothing takes back.
    pub(super) fn form(&self, cx: &App) -> SharedTrait {
        SharedTrait {
            id: None,
            ..self.shared_trait(cx)
        }
    }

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

    /// Bring the form to `form`, keeping the inputs of what stays.
    pub(super) fn show(
        &mut self,
        form: SharedTrait,
        how: Show,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut set = |input: &mut Entity<InputState>, field, text: &str| {
            set_text(input, field, text, how, window, cx)
        };
        set(&mut self.name, Field::RustName, &form.name);
        set(
            &mut self.display_name,
            Field::DisplayName,
            &form.display_name,
        );
        set(&mut self.description, Field::Description, &form.description);
        set(&mut self.supertraits, Field::Supertraits, &form.supertraits);

        let mut old: HashMap<String, MethodDraft> = self
            .methods
            .drain(..)
            .map(|method| (method.key.clone(), method))
            .collect();
        for method in form.methods {
            let mut draft = match old.remove(&method.id) {
                Some(draft) => draft,
                None => MethodDraft::blank(method.id, window, cx),
            };
            let mut set = |input: &mut Entity<InputState>, field, text: &str| {
                set_text(input, field, text, how, window, cx)
            };
            set(&mut draft.name, Field::MethodName, &method.name);
            set(
                &mut draft.return_type,
                Field::ReturnType,
                &method.return_type,
            );
            set(&mut draft.doc, Field::MethodDoc, &method.doc);
            set(
                &mut draft.default_body,
                Field::DefaultBody,
                &method.default_body,
            );
            let mut old_params: HashMap<String, ParameterDraft> = draft
                .params
                .drain(..)
                .map(|parameter| (parameter.key.clone(), parameter))
                .collect();
            for parameter in method.params {
                let mut input = match old_params.remove(&parameter.id) {
                    Some(input) => input,
                    None => ParameterDraft::blank(parameter.id, window, cx),
                };
                let mut set = |input: &mut Entity<InputState>, field, text: &str| {
                    set_text(input, field, text, how, window, cx)
                };
                set(&mut input.name, Field::ParameterName, &parameter.name);
                set(
                    &mut input.type_ref,
                    Field::ParameterType,
                    &parameter.type_ref,
                );
                draft.params.push(input);
            }
            self.methods.push(draft);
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
        // Typing not noted yet is an edit made here.
        self.record("TraitEditor.Undo.EditText", None, cx);
        self.id = shared.id.clone();
        self.show(shared, Show::InPlace, window, cx);
        self.recorded = self.form(cx);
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
