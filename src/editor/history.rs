//! Undo entries for a trait: its texts, and the methods and parameters added
//! and removed.
//!
//! An entry keeps the form as it was before and after the edit. Others may
//! edit the same trait in a session, so a step takes back only what is still
//! as the edit left it.

use std::time::{Duration, Instant};

use gpui::*;
use plugin_editor_api::{undo::lock, DocumentId, UndoService};
use rust_i18n::t;

use super::shared::{SharedMethod, SharedParameter, SharedTrait, Show};
use super::TraitEditor;

/// How long after an edit the next one of the same field still belongs to it
/// (a burst of typing), as in the other editors.
const GESTURE: Duration = Duration::from_millis(900);

/// One undoable edit of the form.
pub(super) struct TraitEdit {
    /// A key of the locale files, translated when shown.
    label: &'static str,
    /// The field typed in. Edits of one field in quick succession are one step.
    field: Option<EntityId>,
    at: Instant,
    before: SharedTrait,
    after: SharedTrait,
    /// What the form does not show, before and after the whole trait was
    /// replaced.
    kept: Option<Box<(Kept, Kept)>>,
}

/// What a trait has besides what its form shows.
#[derive(Clone, PartialEq)]
pub(super) struct Kept {
    pub(super) id: Option<String>,
    pub(super) meta: serde_json::Value,
}

impl TraitEdit {
    /// [`step`](Self::step) for what the form does not show.
    fn step_kept(
        &self,
        id: &mut Option<String>,
        meta: &mut serde_json::Value,
        forward: bool,
    ) -> bool {
        let Some((before, after)) = self.kept.as_deref() else {
            return false;
        };
        let (from, to) = if forward {
            (before, after)
        } else {
            (after, before)
        };
        let (new_id, new_meta) = (from.id != to.id, from.meta != to.meta);
        let (id_steps, meta_steps) = (new_id && *id == from.id, new_meta && *meta == from.meta);
        if id_steps {
            id.clone_from(&to.id);
        }
        if meta_steps {
            meta.clone_from(&to.meta);
        }
        id_steps || meta_steps
    }

    /// Takes the edit back in `now`, or makes it again when `forward`. `false`
    /// when nothing of it is left to change.
    fn step(&self, now: &mut SharedTrait, forward: bool) -> bool {
        let (from, to) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        // Nobody else changed it: whole, with the order of the methods.
        if now == from {
            *now = to.clone();
            return from != to;
        }
        let start = now.clone();
        take(&mut now.name, &from.name, &to.name);
        take(&mut now.display_name, &from.display_name, &to.display_name);
        take(&mut now.description, &from.description, &to.description);
        take(&mut now.supertraits, &from.supertraits, &to.supertraits);
        take_items(&mut now.methods, &from.methods, &to.methods);
        *now != start
    }
}

impl plugin_editor_api::UndoEntry for TraitEdit {
    fn label(&self) -> String {
        t!(self.label).into_owned()
    }

    fn merge(&mut self, next: &Self) -> bool {
        let one_gesture = self.field.is_some()
            && self.field == next.field
            && self.after == next.before
            && next.at.saturating_duration_since(self.at) < GESTURE;
        if one_gesture {
            self.at = next.at;
            self.after = next.after.clone();
        }
        one_gesture
    }
}

/// Bring `now` from `from` to `to`, unless it is no longer `from`.
fn take(now: &mut String, from: &str, to: &str) {
    if from != to && now == from {
        *now = to.to_owned();
    }
}

/// A method or parameter, known by its identity in shared editing.
trait Item: Clone + PartialEq {
    fn id(&self) -> &str;
    /// [`take`] for each of its texts.
    fn take(&mut self, from: &Self, to: &Self);
}

impl Item for SharedParameter {
    fn id(&self) -> &str {
        &self.id
    }

    fn take(&mut self, from: &Self, to: &Self) {
        take(&mut self.name, &from.name, &to.name);
        take(&mut self.type_ref, &from.type_ref, &to.type_ref);
    }
}

impl Item for SharedMethod {
    fn id(&self) -> &str {
        &self.id
    }

    fn take(&mut self, from: &Self, to: &Self) {
        take(&mut self.name, &from.name, &to.name);
        take(&mut self.return_type, &from.return_type, &to.return_type);
        take(&mut self.doc, &from.doc, &to.doc);
        take(&mut self.default_body, &from.default_body, &to.default_body);
        take_items(&mut self.params, &from.params, &to.params);
    }
}

fn find<'a, T: Item>(items: &'a [T], id: &str) -> Option<&'a T> {
    items.iter().find(|item| item.id() == id)
}

fn take_items<T: Item>(now: &mut Vec<T>, from: &[T], to: &[T]) {
    // What `to` does not have goes, unless someone changed it since.
    now.retain(|item| find(to, item.id()).is_some() || find(from, item.id()) != Some(item));
    for (at, item) in to.iter().enumerate() {
        let current = now.iter().position(|other| other.id() == item.id());
        match (find(from, item.id()), current) {
            (Some(old), Some(current)) => now[current].take(old, item),
            (None, None) => {
                // Behind the nearest one before it that is still here.
                let behind = to[..at]
                    .iter()
                    .rev()
                    .find_map(|before| now.iter().position(|other| other.id() == before.id()));
                now.insert(behind.map_or(0, |place| place + 1), item.clone());
            }
            _ => {}
        }
    }
}

impl TraitEditor {
    /// Use the host's undo histories: this trait's is registered there.
    pub fn set_undo_service(&self, service: &UndoService) {
        service.adopt(&DocumentId::for_path(&self.file_path), &self.history);
    }

    /// Note an edit that was just made, as one step of undo. Nothing is noted
    /// when the form is as it was.
    pub(super) fn record(
        &mut self,
        label: &'static str,
        field: Option<EntityId>,
        cx: &mut Context<Self>,
    ) {
        self.push_edit(label, field, None, cx);
    }

    /// Note that the whole trait was replaced, as one step of undo.
    pub(super) fn record_replaced(&mut self, before: Kept, after: Kept, cx: &mut Context<Self>) {
        let kept = (before != after).then(|| Box::new((before, after)));
        self.push_edit("TraitEditor.Undo.Replace", None, kept, cx);
    }

    fn push_edit(
        &mut self,
        label: &'static str,
        field: Option<EntityId>,
        kept: Option<Box<(Kept, Kept)>>,
        cx: &mut Context<Self>,
    ) {
        let after = self.form(cx);
        if after == self.recorded && kept.is_none() {
            return;
        }
        let before = std::mem::replace(&mut self.recorded, after.clone());
        lock(&self.history).push(TraitEdit {
            label,
            field,
            at: Instant::now(),
            before,
            after,
            kept,
        });
        self.mark_dirty(cx);
    }

    /// Undo or Redo of the keys and the menu. The keys reach the editor before
    /// a text field in it, where they act on the text: the field's own binding
    /// has its turn when the editor lets the action pass.
    pub(super) fn step_or_leave_to_field(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.context_stack().iter().any(|c| c.contains("Input")) {
            cx.propagate();
        } else {
            self.step(forward, window, cx);
        }
    }

    /// Take the last edit back, or make the last one taken back again.
    pub(crate) fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_loading() {
            return;
        }
        let mut form = self.form(cx);
        let (id, meta) = (&mut self.id, &mut self.meta);
        let mut step = |edit: &mut TraitEdit| {
            edit.step(&mut form, forward) | edit.step_kept(id, meta, forward)
        };
        let stepped = {
            let mut history = lock(&self.history);
            if forward {
                history.redo(&mut step)
            } else {
                history.undo(&mut step)
            }
        };
        if stepped.is_some() {
            self.show(form, Show::Anew, window, cx);
            self.recorded = self.form(cx);
            self.mark_dirty(cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    // Named one by one: a glob would bring in gpui's own `test` attribute.
    use super::super::input_value;
    use super::{SharedParameter, SharedTrait, TraitEdit, TraitEditor};
    use crate::editor::shared::{SharedMethod, SHARED_FIELDS};
    use gpui::{Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext};
    use plugin_editor_api::{undo::lock, EditsAsset as _, OpenAssetState};
    use ui::collab::SharedModel as _;

    const TRAIT: &str = r#"{
        "schemaVersion": 1, "typeKind": "trait", "id": "t", "name": "Door", "displayName": "Door",
        "methods": [
            { "name": "open", "doc": "Opens it", "default_body": "{ go() }", "signature": {
                "params": [
                    { "name": "speed", "type": { "kind": "Primitive", "name": "f32" } },
                    { "name": "loud", "type": { "kind": "Primitive", "name": "bool" } }
                ],
                "return": { "kind": "Primitive", "name": "bool" } } },
            { "name": "close", "signature": {
                "params": [], "return": { "kind": "Primitive", "name": "()" } } }
        ],
        "meta": {}
    }"#;

    /// The editor of [`TRAIT`] in a window with the keys the host binds.
    fn open(cx: &mut TestAppContext) -> (Entity<TraitEditor>, &mut VisualTestContext) {
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
            plugin_editor_api::bind_undo_keys(cx);
        });
        let mut editor = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let asset = serde_json::from_str(TRAIT).unwrap();
            let path = std::path::PathBuf::from("Door.trait.json");
            let entity = gpui::AppContext::new(cx, |cx| {
                TraitEditor::from_asset(path, asset, None, window, cx)
            });
            editor = Some(entity.clone());
            ui::Root::new(entity.into(), window, cx)
        });
        let editor = editor.unwrap();
        editor.update_in(cx, |editor, window, cx| {
            editor.focus_handle(cx).focus(window, cx)
        });
        cx.run_until_parked();
        (editor, cx)
    }

    fn form(editor: &Entity<TraitEditor>, cx: &VisualTestContext) -> SharedTrait {
        editor.read_with(cx, |editor, cx| editor.form(cx))
    }

    fn names(form: &SharedTrait) -> Vec<&str> {
        form.methods.iter().map(|m| m.name.as_str()).collect()
    }

    #[gpui::test]
    fn a_removed_method_comes_back_whole_and_in_its_place(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx);
        let before = form(&editor, cx);
        assert_eq!(names(&before), ["open", "close"]);
        editor.update_in(cx, |editor, window, cx| editor.remove_method(0, window, cx));
        let after = form(&editor, cx);
        assert_eq!(names(&after), ["close"]);

        editor.update(cx, |editor, _| editor.dirty = false);
        cx.simulate_keystrokes("secondary-z");
        assert!(form(&editor, cx) == before, "with its parameters and texts");
        assert!(
            editor.read_with(cx, |editor, _| editor.dirty),
            "taking an edit back is a change to save"
        );
        cx.simulate_keystrokes("secondary-shift-z");
        assert!(form(&editor, cx) == after);
        assert!(!editor.read_with(cx, |editor, _| lock(&editor.history).can_redo()));
    }

    #[gpui::test]
    fn every_edit_is_a_step(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx);
        let mut seen = vec![form(&editor, cx)];
        let edits: [fn(&mut TraitEditor, &mut gpui::Window, &mut gpui::Context<TraitEditor>); 4] = [
            |editor, window, cx| editor.add_method(window, cx),
            |editor, window, cx| editor.add_parameter(2, window, cx),
            |editor, window, cx| editor.remove_parameter(0, 0, window, cx),
            |editor, window, cx| editor.remove_method(2, window, cx),
        ];
        for edit in edits {
            editor.update_in(cx, |editor, window, cx| edit(editor, window, cx));
            seen.push(form(&editor, cx));
        }
        for at in (0..edits.len()).rev() {
            editor.update_in(cx, |editor, window, cx| editor.step(false, window, cx));
            assert!(form(&editor, cx) == seen[at], "undo to {at}");
        }
        for (at, want) in seen.iter().enumerate().skip(1) {
            editor.update_in(cx, |editor, window, cx| editor.step(true, window, cx));
            assert!(form(&editor, cx) == *want, "redo to {at}");
        }
    }

    #[gpui::test]
    fn typing_is_one_step_and_the_keys_in_a_field_act_on_its_text(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx);
        let focus_doc = |cx: &mut VisualTestContext| {
            editor.update_in(cx, |editor, window, cx| {
                let doc = editor.methods[1].doc.clone();
                doc.update(cx, |doc, cx| doc.focus(window, cx));
            });
            cx.run_until_parked();
        };
        let doc = |cx: &VisualTestContext| {
            editor.read_with(cx, |editor, cx| input_value(&editor.methods[1].doc, cx))
        };
        let steps =
            |cx: &VisualTestContext| editor.read_with(cx, |editor, _| lock(&editor.history).len());
        focus_doc(cx);
        cx.simulate_input("Shuts it");
        cx.run_until_parked();
        assert_eq!((doc(cx).as_str(), steps(cx)), ("Shuts it", 1));

        editor.update_in(cx, |editor, window, cx| {
            editor.remove_method(0, window, cx);
            editor.step(false, window, cx);
        });
        focus_doc(cx);
        cx.simulate_keystrokes("secondary-z");
        cx.run_until_parked();
        assert_ne!(doc(cx), "Shuts it", "the text goes back");
        assert_eq!(names(&form(&editor, cx)), ["open", "close"]);

        // Outside a field, the same keys go back through the edits.
        editor.update_in(cx, |editor, window, cx| {
            editor.focus_handle(cx).focus(window, cx)
        });
        cx.run_until_parked();
        while steps(cx) > 0 {
            cx.simulate_keystrokes("secondary-z");
        }
        assert_eq!(doc(cx), "");
        // The field keeps nothing of the text taken from it.
        focus_doc(cx);
        cx.simulate_keystrokes("secondary-z");
        cx.run_until_parked();
        assert_eq!(doc(cx), "");
    }

    #[gpui::test]
    fn the_edit_menu_undoes(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx);
        editor.update_in(cx, |editor, window, cx| editor.remove_method(0, window, cx));
        cx.run_until_parked();
        let menu = format!("editor-menu-{}", rust_i18n::t!("TraitEditor.Edit"));
        let button = cx.debug_bounds(menu.leak()).expect("the Edit menu");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert_eq!(names(&form(&editor, cx)), ["open", "close"]);
    }

    #[gpui::test]
    fn what_others_changed_stays(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx);
        editor.update_in(cx, |editor, window, cx| editor.remove_method(1, window, cx));
        // Someone renames the method that is left.
        let mut theirs = form(&editor, cx);
        theirs.methods[0].name = "unlock".into();
        editor.update_in(cx, |editor, window, cx| {
            editor.shared_apply(serde_json::to_value(&theirs).unwrap(), window, cx)
        });
        assert_eq!(
            editor.read_with(cx, |editor, _| lock(&editor.history).len()),
            1,
            "their edit is not a step here"
        );
        editor.update_in(cx, |editor, window, cx| editor.step(false, window, cx));
        assert_eq!(names(&form(&editor, cx)), ["unlock", "close"]);
    }

    #[gpui::test]
    fn what_the_form_does_not_show_is_shared(cx: &mut TestAppContext) {
        assert!(SHARED_FIELDS.contains(&"meta"));
        let (editor, cx) = open(cx);
        let snapshot = |cx: &VisualTestContext| {
            editor.read_with(cx, |editor, cx| editor.shared_snapshot(cx).unwrap())
        };
        // Someone's asset tools give it another contract.
        let mut theirs = snapshot(cx);
        theirs["meta"] = r#"{"contractVersion":3}"#.into();
        editor.update_in(cx, |editor, window, cx| {
            editor.shared_apply(theirs.clone(), window, cx)
        });
        let meta = editor.read_with(cx, |editor, _| editor.meta.clone());
        assert_eq!(meta["contractVersion"], 3);
        assert_eq!(snapshot(cx), theirs);

        // One who does not say it leaves it as it is.
        theirs.as_object_mut().unwrap().remove("meta");
        editor.update_in(cx, |editor, window, cx| {
            editor.shared_apply(theirs, window, cx)
        });
        assert_eq!(editor.read_with(cx, |editor, _| editor.meta.clone()), meta);
    }

    #[gpui::test]
    fn a_half_typed_trait_is_unsaved_and_not_unreadable(cx: &mut TestAppContext) {
        let (editor, cx) = open(cx);
        // Two methods with one name cannot be saved yet.
        for _ in 0..2 {
            editor.update_in(cx, |editor, window, cx| editor.add_method(window, cx));
        }
        let state = editor.read_with(cx, |editor, cx| {
            assert!(editor.build_asset(cx).is_err());
            editor.asset_state(cx)
        });
        let OpenAssetState::Ready { text, saved, .. } = state else {
            panic!("{state:?}");
        };
        assert!(!saved);
        assert_eq!(text.matches("new_method").count(), 2);
    }

    #[test]
    fn a_step_leaves_an_added_item_someone_changed() {
        let parameter = |name: &str| SharedParameter {
            id: "p".into(),
            name: name.into(),
            type_ref: "f32".into(),
        };
        let with = |params: Vec<SharedParameter>| SharedTrait {
            methods: vec![SharedMethod {
                id: "m".into(),
                params,
                ..Default::default()
            }],
            ..Default::default()
        };
        let edit = TraitEdit {
            label: "",
            field: None,
            at: std::time::Instant::now(),
            before: with(Vec::new()),
            after: with(vec![parameter("value")]),
            kept: None,
        };
        let mut now = with(vec![parameter("speed")]);
        assert!(!edit.step(&mut now, false));
        assert!(now == with(vec![parameter("speed")]));
        let mut now = with(vec![parameter("value")]);
        assert!(edit.step(&mut now, false));
        assert!(now == edit.before);
    }
}
