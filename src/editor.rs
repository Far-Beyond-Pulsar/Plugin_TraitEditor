mod history;
mod shared;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{prelude::*, *};
use history::TraitEdit;
use plugin_editor_api::{
    undo::lock, DocumentId, EditorMenu, EditorMenuStrip, OpenContents, OpenContentsState, Redo,
    SharedHistory, Undo, UndoService,
};
use rust_i18n::t;
use shared::{loaded_key, SharedMethod, SharedParameter, SharedTrait, Show, SHARED_FIELDS};
use ui::{
    button::{Button, ButtonVariants},
    collab::{share_model, ModelShare},
    dock::{Panel, PanelEvent, PanelState},
    h_flex,
    input::{InputEvent, InputState, TextInput},
    v_flex, ActiveTheme, Disableable, Sizable,
};
use ui_common::document_io::Seen;
use ui_common::{chrome, document_io};
use ui_types_common::{
    validate_name, MethodParam, MethodSignature, TraitAsset, TraitMethod, TypeKind, TypeRef,
};

use crate::check::{check_references, check_shape, project_traits, Refusal};

struct ParameterDraft {
    /// Identity in shared editing; not saved.
    key: String,
    name: Entity<InputState>,
    type_ref: Entity<InputState>,
}

struct MethodDraft {
    /// Identity in shared editing; not saved.
    key: String,
    name: Entity<InputState>,
    return_type: Entity<InputState>,
    doc: Entity<InputState>,
    default_body: Entity<InputState>,
    params: Vec<ParameterDraft>,
}

impl MethodDraft {
    /// An empty draft for a method someone else added.
    fn blank(key: String, window: &mut Window, cx: &mut Context<TraitEditor>) -> Self {
        let method = TraitMethod {
            name: String::new(),
            signature: MethodSignature {
                params: Vec::new(),
                return_type: TypeRef::primitive("()"),
            },
            default_body: None,
            doc: None,
        };
        Self::from_asset(&method, key, window, cx)
    }

    fn from_asset(
        method: &TraitMethod,
        key: String,
        window: &mut Window,
        cx: &mut Context<TraitEditor>,
    ) -> Self {
        let mut used = HashSet::new();
        Self {
            key,
            name: Field::MethodName.input(&method.name, window, cx),
            return_type: Field::ReturnType.input(
                &format_type_ref(&method.signature.return_type),
                window,
                cx,
            ),
            doc: Field::MethodDoc.input(method.doc.as_deref().unwrap_or_default(), window, cx),
            default_body: Field::DefaultBody.input(
                method.default_body.as_deref().unwrap_or_default(),
                window,
                cx,
            ),
            params: method
                .signature
                .params
                .iter()
                .map(|param| {
                    let key = loaded_key(&param.name, &mut used);
                    ParameterDraft::from_asset(param, key, window, cx)
                })
                .collect(),
        }
    }
}

impl ParameterDraft {
    /// An empty draft for a parameter someone else added.
    fn blank(key: String, window: &mut Window, cx: &mut Context<TraitEditor>) -> Self {
        let param = MethodParam {
            name: String::new(),
            type_ref: TypeRef::primitive("String"),
        };
        Self::from_asset(&param, key, window, cx)
    }

    fn from_asset(
        param: &MethodParam,
        key: String,
        window: &mut Window,
        cx: &mut Context<TraitEditor>,
    ) -> Self {
        Self {
            key,
            name: Field::ParameterName.input(&param.name, window, cx),
            type_ref: Field::ParameterType.input(&format_type_ref(&param.type_ref), window, cx),
        }
    }
}

pub struct TraitEditor {
    file_path: PathBuf,
    focus_handle: FocusHandle,
    name: Entity<InputState>,
    display_name: Entity<InputState>,
    description: Entity<InputState>,
    /// Stable identity (`TraitAsset::id`). Kept across saves so Blueprints
    /// that reference this trait by id keep working through renames; minted
    /// on the first save of a trait that has none.
    id: Option<String>,
    /// Supertrait references (ids or project paths), one per line.
    supertraits: Entity<InputState>,
    /// Everything in `meta` (`builtin`, `contractVersion`, ...) round-trips.
    meta: serde_json::Value,
    methods: Vec<MethodDraft>,
    /// The edits made here, offered to the host's undo.
    history: SharedHistory<TraitEdit>,
    /// The form as it was after the last edit in `history`, or another's.
    recorded: SharedTrait,
    dirty: bool,
    load_error: Option<String>,
    save_status: Option<Result<(), String>>,
    share: Option<ModelShare>,
    /// The file being read. The fields are not shown until it is, so nothing
    /// can be typed that reading it would replace, or saved over it.
    loading: Option<Task<()>>,
    /// What the file held when it was last read or written here.
    seen: Seen,
    me: WeakEntity<Self>,
    /// The window it was last drawn in, which new inputs are made in.
    window: AnyWindowHandle,
    /// This editor as tools reach it, once handed over ([`Self::hand_over`]).
    open: Option<Arc<dyn OpenContents>>,
}

impl TraitEditor {
    pub fn open(file_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let empty = empty_asset(file_path.as_path());
        let mut editor = Self::from_asset(file_path.clone(), empty, None, window, cx);
        editor.share = Some(share_model(SHARED_FIELDS, window, cx));
        let seen = editor.seen.clone();
        editor.loading = Some(document_io::read_in(
            window,
            cx,
            &file_path,
            move |path| {
                seen.note_file(path);
                crate::load_trait(path).map_err(|error| error.to_string())
            },
            |editor, read, window, cx| editor.loaded(read, window, cx),
        ));
        editor
    }

    /// Show what the file holds.
    fn loaded(
        &mut self,
        read: Result<TraitAsset, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (asset, load_error) = match read {
            Ok(asset) => (asset, None),
            Err(error) => (empty_asset(&self.file_path), Some(error)),
        };
        self.replace(asset, load_error, window, cx);
        cx.notify();
    }

    /// Start over with `asset`, with nothing to undo.
    fn replace(
        &mut self,
        asset: TraitAsset,
        load_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let share = self.share.take();
        let open = self.open.take();
        // The dock and the host may hold these already.
        let focus_handle = self.focus_handle.clone();
        let history = self.history.clone();
        let seen = self.seen.clone();
        *self = Self::from_asset(self.file_path.clone(), asset, load_error, window, cx);
        self.share = share;
        self.open = open;
        self.focus_handle = focus_handle;
        lock(&history).clear();
        self.history = history;
        self.seen = seen;
    }

    pub(super) fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    fn from_asset(
        file_path: PathBuf,
        asset: TraitAsset,
        load_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let read_only = engine_fs::virtual_fs::mount_of(&file_path);
        let mut used = HashSet::new();
        let mut editor = Self {
            share: None,
            loading: None,
            seen: Seen::default(),
            me: cx.weak_entity(),
            window: window.window_handle(),
            open: None,
            file_path,
            focus_handle: cx.focus_handle(),
            name: Field::RustName.input(&asset.name, window, cx),
            display_name: Field::DisplayName.input(&asset.display_name, window, cx),
            description: Field::Description.input(
                asset.description.as_deref().unwrap_or_default(),
                window,
                cx,
            ),
            id: asset.id.clone(),
            supertraits: Field::Supertraits.input(&asset.supertraits.join("\n"), window, cx),
            meta: asset.meta.clone(),
            methods: asset
                .methods
                .iter()
                .map(|method| {
                    let key = loaded_key(&method.name, &mut used);
                    MethodDraft::from_asset(method, key, window, cx)
                })
                .collect(),
            dirty: false,
            load_error,
            // A trait the engine or a plugin serves (its read-only mount)
            // says so up front; saving it fails with the mount's error.
            save_status: read_only.map(|mount| {
                Err(t!("TraitEditor.Error.ReadOnly", mount = mount.to_string()).to_string())
            }),
            history: Default::default(),
            recorded: Default::default(),
        };
        editor.recorded = editor.form(cx);
        editor
    }

    // Each of these takes the keys from the text field that had them, which may
    // be gone: Undo is to act on the edit just made.

    fn add_method(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let method = TraitMethod {
            name: "new_method".to_owned(),
            signature: MethodSignature {
                params: Vec::new(),
                return_type: TypeRef::primitive("()"),
            },
            default_body: None,
            doc: None,
        };
        let key = uuid::Uuid::new_v4().to_string();
        self.methods
            .push(MethodDraft::from_asset(&method, key, window, cx));
        self.record("TraitEditor.Undo.AddMethod", None, cx);
        self.focus_handle.focus(window, cx);
    }

    fn add_parameter(&mut self, method_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(method) = self.methods.get_mut(method_index) {
            let parameter = MethodParam {
                name: "value".to_owned(),
                type_ref: TypeRef::primitive("String"),
            };
            method.params.push(ParameterDraft::from_asset(
                &parameter,
                uuid::Uuid::new_v4().to_string(),
                window,
                cx,
            ));
            self.record("TraitEditor.Undo.AddParameter", None, cx);
            self.focus_handle.focus(window, cx);
        }
    }

    fn remove_method(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.methods.len() {
            self.methods.remove(index);
            self.record("TraitEditor.Undo.RemoveMethod", None, cx);
            self.focus_handle.focus(window, cx);
        }
    }

    fn remove_parameter(
        &mut self,
        method_index: usize,
        parameter_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(method) = self.methods.get_mut(method_index) {
            if parameter_index < method.params.len() {
                method.params.remove(parameter_index);
                self.record("TraitEditor.Undo.RemoveParameter", None, cx);
                self.focus_handle.focus(window, cx);
            }
        }
    }

    fn mark_dirty(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.save_status = None;
        cx.notify();
    }

    /// The asset a save would write, checked. One without an id gets one.
    fn build_asset(&self, cx: &App) -> Result<TraitAsset, String> {
        let mut asset = self.draft(cx)?;
        check_shape(&asset).map_err(shown_refusal)?;
        asset
            .id
            .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        Ok(asset)
    }

    /// The form as an asset, not checked. Fails on a type that cannot be read.
    fn draft(&self, cx: &App) -> Result<TraitAsset, String> {
        let name = input_value(&self.name, cx).trim().to_owned();
        let display_name = input_value(&self.display_name, cx).trim().to_owned();
        let description = input_value(&self.description, cx).trim().to_owned();

        let mut methods = Vec::with_capacity(self.methods.len());
        for method in &self.methods {
            let method_name = input_value(&method.name, cx).trim().to_owned();
            let mut params = Vec::with_capacity(method.params.len());
            for parameter in &method.params {
                let parameter_name = input_value(&parameter.name, cx).trim().to_owned();
                let type_ref =
                    parse_type_ref(&input_value(&parameter.type_ref, cx)).map_err(|error| {
                        t!(
                            "TraitEditor.Error.ParameterType",
                            method = method_name,
                            parameter = parameter_name,
                            error = error
                        )
                        .to_string()
                    })?;
                params.push(MethodParam {
                    name: parameter_name,
                    type_ref,
                });
            }

            let return_type =
                parse_type_ref(&input_value(&method.return_type, cx)).map_err(|error| {
                    t!(
                        "TraitEditor.Error.ReturnType",
                        method = method_name,
                        error = error
                    )
                    .to_string()
                })?;
            let doc = non_empty(input_value(&method.doc, cx));
            let default_body = non_empty(input_value(&method.default_body, cx));
            methods.push(TraitMethod {
                name: method_name,
                signature: MethodSignature {
                    params,
                    return_type,
                },
                default_body,
                doc,
            });
        }

        let supertraits: Vec<String> = input_value(&self.supertraits, cx)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        let asset = TraitAsset {
            schema_version: 1,
            type_kind: TypeKind::Trait,
            id: self.id.clone(),
            name,
            display_name,
            description: non_empty(description),
            supertraits,
            methods,
            meta: if self.meta.is_object() {
                self.meta.clone()
            } else {
                serde_json::Value::Object(Default::default())
            },
        };
        Ok(asset)
    }

    /// Check the fields against the project's types and write them, off the UI
    /// thread. They stay unsaved until the file has them.
    fn save(&mut self, cx: &mut Context<Self>) {
        // How it went is in the status line.
        drop(self.save_then(false, cx));
    }

    /// With `keep_theirs`, a file someone else wrote since it was read is not
    /// replaced.
    fn save_then(&mut self, keep_theirs: bool, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        if self.is_loading() {
            return Task::ready(Err("the trait is still being read".to_owned()));
        }
        if let Some(error) = &self.load_error {
            self.save_status = Some(Err(
                t!("TraitEditor.Error.SourceFailed", error = error).to_string()
            ));
            cx.notify();
            return Task::ready(Err(
                t!("TraitEditor.Error.SourceFailed", error = error).to_string()
            ));
        }
        let asset = match self.build_asset(cx) {
            Ok(asset) => asset,
            Err(error) => {
                self.save_status = Some(Err(error.clone()));
                cx.notify();
                return Task::ready(Err(error));
            }
        };
        // The id it is written with, so a later save keeps it.
        self.id = asset.id.clone();

        let written = asset.clone();
        let seen = self.seen.clone();
        cx.notify();
        document_io::write_then(
            cx,
            self.file_path.clone(),
            move |path| {
                // The bytes `write_trait` writes.
                let bytes = serde_json::to_vec_pretty(&written).unwrap_or_default();
                if keep_theirs {
                    seen.check(path, &bytes)?;
                }
                write_trait(path, &written)?;
                seen.note(&bytes);
                Ok(())
            },
            move |editor, result, cx| {
                // What was typed meanwhile is not in the file.
                if result.is_ok() && editor.build_asset(cx).ok().as_ref() == Some(&asset) {
                    editor.dirty = false;
                    lock(&editor.history).mark_saved();
                }
                editor.save_status = Some(result.clone());
                cx.notify();
            },
        )
    }

    /// Hand this editor to tools ([`UndoService::register_contents`]). The
    /// history is handed over by [`Self::set_undo_service`].
    pub(crate) fn hand_over(&mut self, service: &UndoService, cx: &mut Context<Self>) {
        let open = self.open.get_or_insert_with(|| {
            Arc::new(Handle {
                editor: cx.weak_entity(),
            })
        });
        service.register_contents(&DocumentId::for_path(&self.file_path), open);
    }

    /// The text of the form, as a save writes it.
    fn contents(&self, cx: &App) -> Result<String, String> {
        if self.is_loading() {
            return Err("the editor is still reading the file; try again".to_owned());
        }
        if let Some(error) = &self.load_error {
            return Err(format!("the editor could not read the file: {error}"));
        }
        let mut asset = self
            .draft(cx)
            .map_err(|error| format!("the form in the open editor cannot be read yet: {error}"))?;
        if !asset.meta.is_object() {
            asset.meta = serde_json::Value::Object(Default::default());
        }
        serde_json::to_string_pretty(&asset).map_err(|error| error.to_string())
    }

    /// Put `contents` in place of the form's, unsaved and as one step of Undo,
    /// if the form still holds `expected`.
    fn replace_contents(
        &mut self,
        expected: &str,
        contents: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.contents(cx)? != expected {
            return Err("the file has changed in its editor since it was read".to_owned());
        }
        let asset: TraitAsset =
            serde_json::from_str(contents).map_err(|error| format!("contents: {error}"))?;
        let focused = self.focus_handle.contains_focused(window, cx);
        // Typing not noted yet is a step of its own.
        self.record("TraitEditor.Undo.EditText", None, cx);
        let form = self.form_for(&asset, cx);
        self.show(form, Show::Anew, window, cx);
        if self.id.is_none() {
            self.id = asset.id;
        }
        self.record("TraitEditor.Undo.ReplaceContents", None, cx);
        // The input that had the keys may be gone.
        if focused {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
        Ok(())
    }

    /// `asset` as the form's texts. A method or parameter that keeps its name
    /// keeps its identity.
    fn form_for(&self, asset: &TraitAsset, cx: &App) -> SharedTrait {
        let new_key = || uuid::Uuid::new_v4().to_string();
        let methods = asset
            .methods
            .iter()
            .map(|method| {
                let old = self
                    .methods
                    .iter()
                    .find(|old| input_value(&old.name, cx).trim() == method.name);
                SharedMethod {
                    id: old.map_or_else(new_key, |old| old.key.clone()),
                    name: method.name.clone(),
                    return_type: format_type_ref(&method.signature.return_type),
                    doc: method.doc.clone().unwrap_or_default(),
                    default_body: method.default_body.clone().unwrap_or_default(),
                    params: method
                        .signature
                        .params
                        .iter()
                        .map(|param| SharedParameter {
                            id: old
                                .and_then(|old| {
                                    old.params
                                        .iter()
                                        .find(|old| input_value(&old.name, cx).trim() == param.name)
                                })
                                .map_or_else(new_key, |old| old.key.clone()),
                            name: param.name.clone(),
                            type_ref: format_type_ref(&param.type_ref),
                        })
                        .collect(),
                }
            })
            .collect();
        SharedTrait {
            name: asset.name.clone(),
            display_name: asset.display_name.clone(),
            description: asset.description.clone().unwrap_or_default(),
            supertraits: asset.supertraits.join("\n"),
            id: None,
            methods,
        }
    }

    fn reset_to_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asset = empty_asset(&self.file_path);
        self.replace(asset, None, window, cx);
        self.dirty = true;
        cx.notify();
    }
}

/// A trait editor handed to tools.
struct Handle {
    editor: WeakEntity<TraitEditor>,
}

impl OpenContents for Handle {
    fn state(&self, cx: &mut App) -> Result<OpenContentsState, String> {
        let editor = self.editor.upgrade().ok_or("the editor has closed")?;
        let editor = editor.read(cx);
        Ok(OpenContentsState {
            text: editor.contents(cx)?,
            unsaved: editor.dirty,
            cannot_undo: false,
        })
    }

    fn replace(&self, expected: &str, contents: &str, cx: &mut App) -> Result<(), String> {
        let editor = self.editor.upgrade().ok_or("the editor has closed")?;
        let window = editor.read(cx).window;
        window
            .update(cx, |_, window, cx| {
                editor.update(cx, |editor, cx| {
                    editor.replace_contents(expected, contents, window, cx)
                })
            })
            .map_err(|_| "show the editor's tab, then try again".to_owned())?
    }
}

/// A refusal of [`crate::check`], as the form says it.
fn shown_refusal(refusal: Refusal) -> String {
    match refusal {
        Refusal::Name(error) => return error,
        Refusal::DisplayNameEmpty => t!("TraitEditor.Error.DisplayNameEmpty"),
        Refusal::MethodName { method, error } => t!(
            "TraitEditor.Error.Method",
            number = method + 1,
            error = error
        ),
        Refusal::MethodTwice { name, .. } => {
            t!("TraitEditor.Error.DuplicateMethod", name = name)
        }
        Refusal::ParameterName {
            name,
            parameter,
            error,
            ..
        } => t!(
            "TraitEditor.Error.ParameterName",
            method = name,
            number = parameter + 1,
            error = error
        ),
        Refusal::ParameterTwice { name, twice, .. } => t!(
            "TraitEditor.Error.DuplicateParameter",
            parameter = twice,
            method = name
        ),
        Refusal::Type {
            name,
            parameter: Some((_, parameter)),
            error,
            ..
        } => t!(
            "TraitEditor.Error.ParameterType",
            method = name,
            parameter = parameter,
            error = error
        ),
        Refusal::Type { name, error, .. } => {
            t!("TraitEditor.Error.ReturnType", method = name, error = error)
        }
        Refusal::NameInUse(name) => t!("TraitEditor.Error.NameInUse", name = name),
        Refusal::SupertraitBlank(_) => t!("TraitEditor.Error.SupertraitBlank"),
        Refusal::SupertraitTwice { reference, .. } => {
            t!("TraitEditor.Error.SupertraitTwice", name = reference)
        }
        Refusal::NoSuchTrait { reference, .. } => {
            t!("TraitEditor.Error.NoSuchTrait", name = reference)
        }
        Refusal::ExtendsItself { reference, .. } => {
            t!("TraitEditor.Error.ExtendsItself", name = reference)
        }
    }
    .to_string()
}

impl EventEmitter<PanelEvent> for TraitEditor {}

impl Focusable for TraitEditor {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Panel for TraitEditor {
    fn panel_name(&self) -> &'static str {
        "trait-editor"
    }

    fn panel_file_path(&self, _cx: &App) -> Option<PathBuf> {
        Some(self.file_path.clone())
    }

    fn tab_unsaved(&self, _cx: &App) -> bool {
        self.dirty
    }

    fn can_save_tab(&self, _cx: &App) -> bool {
        !self.is_loading() && self.load_error.is_none()
    }

    fn save_tab(&mut self, _: &mut Window, cx: &mut App) -> ui::dock::SaveTab {
        document_io::save_later(self.me.clone(), cx, |editor, cx| editor.save_then(true, cx))
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        self.file_path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| t!("TraitEditor.Title").to_string())
            .into_any_element()
    }

    fn dump(&self, _cx: &App) -> PanelState {
        PanelState {
            panel_name: self.panel_name().to_owned(),
            ..Default::default()
        }
    }
}

impl Render for TraitEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The tab may have moved to another window.
        self.window = window.window_handle();
        if self.is_loading() {
            return document_io::loading_view(cx);
        }
        self.bind_carets(window, cx);
        let theme = cx.theme();
        let save_button = Button::new("save-trait")
            .label(if self.dirty {
                t!("TraitEditor.SaveChanges").to_string()
            } else {
                t!("TraitEditor.Save").to_string()
            })
            .disabled(self.load_error.is_some())
            .small()
            .primary()
            .on_click(cx.listener(|this, _, _, cx| this.save(cx)));

        let edit_menu = EditorMenuStrip::new("trait-editor-menus")
            .menu(
                EditorMenu::new(t!("TraitEditor.Edit").to_string()).undo_redo(
                    t!("TraitEditor.Undo").to_string(),
                    t!("TraitEditor.Redo").to_string(),
                    Some(self.history.clone() as _),
                ),
            )
            .action_context(self.focus_handle.clone());

        let load_error = self.load_error.clone();
        let save_status = self.save_status.clone();
        let toolbar = chrome::toolbar(cx)
            .child(edit_menu)
            .child(div().flex_1())
            .child(save_button);
        let editor = v_flex()
            .id("trait-page")
            .flex_1()
            .min_h_0()
            .gap_4()
            .p_4()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t!("TraitEditor.Heading").to_string()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(self.file_path.to_string_lossy().to_string()),
                    ),
            )
            .when_some(load_error, |element, error| {
                element.child(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .rounded_md()
                        .bg(theme.danger.opacity(0.12))
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.danger)
                                .child(t!("TraitEditor.Error.Load", error = error).to_string()),
                        )
                        .child(
                            Button::new("reset-trait")
                                .label(t!("TraitEditor.StartEmpty").to_string())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reset_to_empty(window, cx)
                                })),
                        ),
                )
            })
            .child(section(t!("TraitEditor.Section.Identity").to_string()))
            .child(labeled_input(
                t!("TraitEditor.RustName").to_string(),
                TextInput::new(&self.name).w_full(),
            ))
            .child(labeled_input(
                t!("TraitEditor.DisplayName").to_string(),
                TextInput::new(&self.display_name).w_full(),
            ))
            .child(labeled_input(
                t!("TraitEditor.Description").to_string(),
                TextInput::new(&self.description).w_full(),
            ))
            .child(labeled_input(
                t!("TraitEditor.Supertraits").to_string(),
                TextInput::new(&self.supertraits).w_full(),
            ))
            .when_some(self.id.clone(), |element, id| {
                element.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t!("TraitEditor.TraitId", id = id).to_string()),
                )
            })
            .child(section(t!("TraitEditor.Section.Methods").to_string()))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t!("TraitEditor.Hint").to_string()),
            )
            .children(
                self.methods
                    .iter()
                    .enumerate()
                    .map(|(method_index, method)| {
                        let remove = Button::new(format!("remove-method-{method_index}"))
                            .label(t!("TraitEditor.Remove").to_string())
                            .small()
                            .danger()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_method(method_index, window, cx)
                            }));
                        let add_parameter = Button::new(format!("add-param-{method_index}"))
                            .label(t!("TraitEditor.AddParameter").to_string())
                            .small()
                            .ghost()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.add_parameter(method_index, window, cx)
                            }));

                        v_flex()
                            .gap_3()
                            .p_3()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.sidebar)
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div().font_weight(FontWeight::SEMIBOLD).child(
                                            t!("TraitEditor.Method", number = method_index + 1)
                                                .to_string(),
                                        ),
                                    )
                                    .child(remove),
                            )
                            .child(labeled_input(
                                t!("TraitEditor.Name").to_string(),
                                TextInput::new(&method.name).w_full(),
                            ))
                            .child(labeled_input(
                                t!("TraitEditor.ReturnType").to_string(),
                                TextInput::new(&method.return_type).w_full(),
                            ))
                            .child(
                                v_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(t!("TraitEditor.Parameters").to_string()),
                                    )
                                    .children(method.params.iter().enumerate().map(
                                        |(parameter_index, parameter)| {
                                            let remove_parameter = Button::new(format!(
                                                "remove-param-{method_index}-{parameter_index}"
                                            ))
                                            .label("×")
                                            .ghost()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.remove_parameter(
                                                    method_index,
                                                    parameter_index,
                                                    window,
                                                    cx,
                                                )
                                            }));
                                            h_flex()
                                                .items_center()
                                                .gap_2()
                                                .child(TextInput::new(&parameter.name).flex_1())
                                                .child(TextInput::new(&parameter.type_ref).flex_1())
                                                .child(remove_parameter)
                                        },
                                    ))
                                    .child(add_parameter),
                            )
                            .child(labeled_input(
                                t!("TraitEditor.Documentation").to_string(),
                                TextInput::new(&method.doc).w_full(),
                            ))
                            .child(labeled_input(
                                t!("TraitEditor.DefaultBody").to_string(),
                                TextInput::new(&method.default_body).w_full(),
                            ))
                    }),
            )
            .child(
                Button::new("add-method")
                    .label(t!("TraitEditor.AddMethod").to_string())
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| this.add_method(window, cx))),
            )
            .when_some(save_status, |element, result| {
                let (message, color) = match result {
                    Ok(()) => (t!("TraitEditor.Saved").to_string(), theme.success),
                    Err(error) => (error, theme.danger),
                };
                element.child(div().text_sm().text_color(color).child(message))
            })
            .when(self.dirty, |element| {
                element.child(
                    div()
                        .text_sm()
                        .text_color(theme.warning)
                        .child(t!("TraitEditor.Unsaved").to_string()),
                )
            });

        div()
            .size_full()
            .bg(theme.sidebar)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &Undo, window, cx| {
                this.step_or_leave_to_field(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Redo, window, cx| {
                this.step_or_leave_to_field(true, window, cx)
            }))
            .child(v_flex().size_full().child(toolbar).child(editor))
            .into_any_element()
    }
}

/// A field of the form.
#[derive(Clone, Copy)]
enum Field {
    RustName,
    DisplayName,
    Description,
    Supertraits,
    MethodName,
    ReturnType,
    MethodDoc,
    DefaultBody,
    ParameterName,
    ParameterType,
}

impl Field {
    /// An input for this field, with nothing to undo in it.
    fn input(
        self,
        value: &str,
        window: &mut Window,
        cx: &mut Context<TraitEditor>,
    ) -> Entity<InputState> {
        let placeholder = match self {
            Self::RustName => t!("TraitEditor.Placeholder.RustTypeName"),
            Self::DisplayName => t!("TraitEditor.DisplayName"),
            Self::Description => t!("TraitEditor.Placeholder.Description"),
            Self::Supertraits => t!("TraitEditor.Placeholder.Supertraits"),
            Self::MethodName => "method_name".into(),
            Self::ReturnType => t!("TraitEditor.Placeholder.ReturnType"),
            Self::MethodDoc => t!("TraitEditor.Placeholder.MethodDoc"),
            Self::DefaultBody => t!("TraitEditor.Placeholder.DefaultBody"),
            Self::ParameterName => "parameter".into(),
            Self::ParameterType => t!("TraitEditor.Placeholder.ParameterType"),
        };
        let multiline = matches!(
            self,
            Self::Description | Self::Supertraits | Self::MethodDoc | Self::DefaultBody
        );
        create_input(window, cx, value, &placeholder, multiline)
    }
}

fn create_input(
    window: &mut Window,
    cx: &mut Context<TraitEditor>,
    value: &str,
    placeholder: &str,
    multiline: bool,
) -> Entity<InputState> {
    let input = cx.new(|cx| {
        let state = InputState::new(window, cx)
            .default_value(value.to_owned())
            .placeholder(placeholder);
        if multiline {
            state.multi_line().auto_grow(2, 6)
        } else {
            state
        }
    });
    cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            this.record("TraitEditor.Undo.EditText", Some(input.entity_id()), cx);
        }
    })
    .detach();
    input
}

fn input_value(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().to_string()
}

fn empty_asset(path: &std::path::Path) -> TraitAsset {
    let name = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("NewTrait")
        .strip_suffix(".trait")
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("NewTrait")
        });
    TraitAsset {
        schema_version: 1,
        type_kind: TypeKind::Trait,
        id: Some(uuid::Uuid::new_v4().to_string()),
        name: sanitize_type_name(name),
        display_name: name.to_owned(),
        description: None,
        supertraits: Vec::new(),
        methods: Vec::new(),
        meta: serde_json::Value::Object(Default::default()),
    }
}

fn sanitize_type_name(value: &str) -> String {
    let mut name = String::new();
    for (index, character) in value.chars().enumerate() {
        if character.is_ascii_alphanumeric() || character == '_' {
            if index == 0 && character.is_ascii_digit() {
                name.push('_');
            }
            name.push(character);
        } else if !name.ends_with('_') {
            name.push('_');
        }
    }
    let name = name.trim_matches('_');
    if name.is_empty() {
        "NewTrait".to_owned()
    } else {
        name.to_owned()
    }
}

fn parse_type_ref(value: &str) -> Result<TypeRef, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(t!("TraitEditor.Error.TypeEmpty").to_string());
    }
    if let Some(alias) = value.strip_prefix("alias:") {
        let alias = alias.trim();
        validate_name(alias).map_err(|error| error.to_string())?;
        return Ok(TypeRef::alias(alias));
    }
    let primitive = ui_types_common::PRIMITIVES.contains(&value);
    if primitive {
        Ok(TypeRef::primitive(value))
    } else {
        Ok(TypeRef::path(value))
    }
}

fn format_type_ref(type_ref: &TypeRef) -> String {
    match type_ref {
        TypeRef::Primitive { name } => name.clone(),
        TypeRef::Path { path } => path.clone(),
        TypeRef::AliasRef { alias } => format!("alias:{alias}"),
    }
}

fn non_empty(value: String) -> Option<String> {
    let value = value.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

/// Write `asset` to `path` if it is valid among the project's types. Blocks:
/// not for the UI thread.
fn write_trait(path: &std::path::Path, asset: &TraitAsset) -> Result<(), String> {
    let index = load_type_index_for_asset(path)?;
    let project = index_root(path)?;
    let before = crate::load_trait(path).ok();
    check_references(asset, before.as_ref(), project_traits(&project).db())
        .map_err(shown_refusal)?;
    ui_types_common::validate_trait(asset, &index)
        .map_err(|error| t!("TraitEditor.Error.Invalid", error = error.to_string()).to_string())?;
    let bytes = serde_json::to_vec_pretty(asset).map_err(|error| {
        t!("TraitEditor.Error.Serialize", error = error.to_string()).to_string()
    })?;
    engine_fs::virtual_fs::save_file(path, &bytes)
        .map_err(|error| t!("TraitEditor.Error.Save", error = error.to_string()).to_string())
}

/// The project folder a trait file belongs to.
fn index_root(file_path: &std::path::Path) -> Result<PathBuf, String> {
    let parent = file_path
        .parent()
        .ok_or_else(|| t!("TraitEditor.Error.OutsideProject").to_string())?;
    // Trait assets can live anywhere in the project. Preserve the conventional
    // types/traits layout while also supporting root-level and custom-folder
    // assets created by earlier editor versions.
    let project_root = if parent.ends_with(std::path::Path::new("types").join("traits")) {
        parent
            .parent()
            .and_then(std::path::Path::parent)
            .ok_or_else(|| t!("TraitEditor.Error.NoProjectRoot").to_string())?
    } else {
        parent
            .ancestors()
            .find(|candidate| {
                engine_fs::virtual_fs::exists(&candidate.join(".pulsar")).unwrap_or(false)
                    || engine_fs::virtual_fs::exists(
                        &candidate.join("type-index").join("index.json"),
                    )
                    .unwrap_or(false)
            })
            .unwrap_or(parent)
    };
    Ok(project_root.to_owned())
}

pub(crate) fn load_type_index_for_asset(
    file_path: &std::path::Path,
) -> Result<ui_types_common::TypeIndex, String> {
    let project_root = index_root(file_path)?;
    let index_path = project_root.join("type-index").join("index.json");
    match engine_fs::virtual_fs::exists(&index_path) {
        Ok(false) => Ok(ui_types_common::TypeIndex::default()),
        Ok(true) => {
            let bytes = engine_fs::virtual_fs::read_file(&index_path).map_err(|error| {
                t!("TraitEditor.Error.LoadIndex", error = error.to_string()).to_string()
            })?;
            serde_json::from_slice(&bytes).map_err(|error| {
                t!("TraitEditor.Error.BadIndex", error = error.to_string()).to_string()
            })
        }
        Err(error) => {
            Err(t!("TraitEditor.Error.InspectIndex", error = error.to_string()).to_string())
        }
    }
}

fn section(title: String) -> impl IntoElement {
    div()
        .pt_2()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

fn labeled_input(label: String, input: impl IntoElement) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
        .child(input)
}

#[cfg(test)]
mod load_tests {
    use gpui::{AppContext as _, TestAppContext};

    use core::prelude::v1::test;

    use super::*;

    #[gpui::test]
    fn a_trait_not_read_yet_cannot_be_saved_over(cx: &mut TestAppContext) {
        cx.update(ui::init);
        let dir = std::env::temp_dir().join(format!("trait_editor_load_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Held.trait.json");
        std::fs::write(&path, "{ definitely not json").unwrap();

        let opened = path.clone();
        let (editor, cx) =
            cx.add_window_view(move |window, cx| TraitEditor::open(opened, window, cx));
        // Saving before the read is done must do nothing.
        editor.update(cx, |editor, cx| editor.save(cx));
        cx.run_until_parked();
        ui_common::document_io::wait_for_writes();

        assert!(editor.read_with(cx, |editor, _| !editor.is_loading()
            && editor.load_error.is_some()));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ definitely not json"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[gpui::test]
    fn a_save_for_the_person_leaves_a_file_someone_else_wrote(cx: &mut TestAppContext) {
        cx.update(ui::init);
        let dir = std::env::temp_dir().join(format!("trait_editor_theirs_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Held.trait.json");
        std::fs::write(&path, "{}").unwrap();

        let opened = path.clone();
        let (editor, cx) =
            cx.add_window_view(move |window, cx| TraitEditor::open(opened, window, cx));
        cx.run_until_parked();
        std::fs::write(&path, "theirs").unwrap();

        let save = editor.update_in(cx, |editor, window, cx| {
            // A file that did not load is not saved at all.
            editor.load_error = None;
            editor.save_tab(window, cx)
        });
        let ended = std::rc::Rc::new(std::cell::RefCell::new(None));
        let told = ended.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |_| *told.borrow_mut() = Some(save.await))
                .detach();
        });
        cx.run_until_parked();
        ui_common::document_io::wait_for_writes();
        cx.run_until_parked();

        assert!(matches!(*ended.borrow(), Some(Err(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs");
        std::fs::remove_dir_all(&dir).ok();
    }
}
