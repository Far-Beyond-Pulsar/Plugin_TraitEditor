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
}

impl TraitEdit {
    /// Takes the edit back in `now`, or makes it again when `forward`. `false`
    /// when nothing of it is left to change.
    fn step(&self, now: &mut SharedTrait, forward: bool) -> bool {
        let (from, to) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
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

/// The ids of the items that `among` also has, in the order of `items`.
fn ids_among<'a, T: Item>(items: &'a [T], among: &[T]) -> Vec<&'a str> {
    items
        .iter()
        .map(Item::id)
        .filter(|id| find(among, id).is_some())
        .collect()
}

fn take_items<T: Item>(now: &mut Vec<T>, from: &[T], to: &[T]) {
    // Whether what all three have is still in `from`'s order: only then is the
    // order part of what the step takes back. Someone else's order stays.
    let ordered = {
        let mut here = ids_among(now, from);
        here.retain(|id| find(to, id).is_some());
        let mut was = ids_among(from, now);
        was.retain(|id| find(to, id).is_some());
        here == was
    };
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
    if ordered {
        put_in_order(now, to);
    }
}

/// Put the items of `now` that `to` has into `to`'s order, in the places they
/// hold together.
fn put_in_order<T: Item>(now: &mut [T], to: &[T]) {
    let place_in_to = |item: &T| to.iter().position(|other| other.id() == item.id());
    let places: Vec<usize> = (0..now.len())
        .filter(|&at| place_in_to(&now[at]).is_some())
        .collect();
    let mut items: Vec<T> = places.iter().map(|&at| now[at].clone()).collect();
    items.sort_by_key(|item| place_in_to(item));
    for (at, item) in places.into_iter().zip(items) {
        now[at] = item;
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
        let after = self.form(cx);
        if after == self.recorded {
            return;
        }
        let before = std::mem::replace(&mut self.recorded, after.clone());
        lock(&self.history).push(TraitEdit {
            label,
            field,
            at: Instant::now(),
            before,
            after,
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
    pub(super) fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_loading() {
            return;
        }
        let mut form = self.form(cx);
        let stepped = {
            let mut history = lock(&self.history);
            if forward {
                history.redo(|edit| edit.step(&mut form, true))
            } else {
                history.undo(|edit| edit.step(&mut form, false))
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
    use crate::editor::shared::SharedMethod;
    use gpui::{Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext};
    use plugin_editor_api::undo::lock;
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
        };
        let mut now = with(vec![parameter("speed")]);
        assert!(!edit.step(&mut now, false));
        assert!(now == with(vec![parameter("speed")]));
        let mut now = with(vec![parameter("value")]);
        assert!(edit.step(&mut now, false));
        assert!(now == edit.before);
    }

    /// Replace the open copy as a tool does.
    fn replace(
        undo: &plugin_editor_api::UndoService,
        editor: &Entity<TraitEditor>,
        change: impl FnOnce(&mut serde_json::Value),
        cx: &mut VisualTestContext,
    ) {
        editor.update(cx, |editor, cx| editor.hand_over(undo, cx));
        let path = editor.read_with(cx, |editor, _| editor.file_path.clone());
        let open = undo.contents(&plugin_editor_api::DocumentId::for_path(&path));
        let [open] = open.as_slice() else {
            panic!("the editor is handed over once, not {} times", open.len());
        };
        gpui::TestAppContext::update(cx, |cx| {
            let state = open.state(cx).expect("the form");
            assert!(!state.cannot_undo);
            let mut asset = serde_json::from_str(&state.text).expect("the form's JSON");
            change(&mut asset);
            open.replace(&state.text, &asset.to_string(), cx)
                .expect("replaced");
        });
    }

    #[gpui::test]
    fn undo_takes_back_a_reordering_replacement(cx: &mut TestAppContext) {
        let undo = plugin_editor_api::UndoService::default();
        let (editor, cx) = open(cx);
        let before = editor.read_with(cx, |editor, cx| editor.form(cx));

        replace(
            &undo,
            &editor,
            |asset| {
                asset["methods"][0]["signature"]["params"]
                    .as_array_mut()
                    .expect("params")
                    .reverse();
                asset["methods"].as_array_mut().expect("methods").reverse();
            },
            cx,
        );
        let after = editor.read_with(cx, |editor, cx| editor.form(cx));
        assert!(after != before);

        editor.update_in(cx, |editor, window, cx| editor.step(false, window, cx));
        assert!(editor.read_with(cx, |editor, cx| editor.form(cx) == before));
        editor.update_in(cx, |editor, window, cx| editor.step(true, window, cx));
        assert!(editor.read_with(cx, |editor, cx| editor.form(cx) == after));
    }
}
