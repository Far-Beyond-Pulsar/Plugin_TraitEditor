mod history;
mod shared;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui::{prelude::*, *};
use history::{Kept, TraitEdit};
use plugin_editor_api::{
    track_asset, undo::lock, EditorMenu, EditorMenuStrip, EditsAsset, OpenAssetState, Redo,
    SharedHistory, Undo,
};
use rust_i18n::t;
use shared::{loaded_key, SharedTrait, SHARED_FIELDS};
use ui::{
    button::{Button, ButtonVariants},
    collab::{share_model, ModelShare},
    dock::{Panel, PanelEvent, PanelState},
    h_flex,
    input::{InputEvent, InputState, TextInput},
    v_flex, ActiveTheme, Disableable,
};
use ui_common::document_io;
use ui_types_common::{
    validate_name, MethodParam, MethodSignature, TraitAsset, TraitMethod, TypeKind, TypeRef,
};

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
    /// What the asset tools gave the form to hold, until its window takes it:
    /// the fields cannot be made without one.
    replacing: Option<TraitAsset>,
}

impl TraitEditor {
    pub fn open(file_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let empty = empty_asset(file_path.as_path());
        let mut editor = Self::from_asset(file_path.clone(), empty, None, window, cx);
        editor.share = Some(share_model(SHARED_FIELDS, window, cx));
        track_asset(cx);
        cx.observe_in(&cx.entity(), window, |this, _, window, cx| {
            if let Some(asset) = this.replacing.take() {
                this.take_asset(asset, window, cx);
            }
        })
        .detach();
        editor.loading = Some(document_io::read_in(
            window,
            cx,
            &file_path,
            |path| crate::load_trait(path).map_err(|error| error.to_string()),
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
        // The dock and the host may hold these already.
        let focus_handle = self.focus_handle.clone();
        let history = self.history.clone();
        *self = Self::from_asset(self.file_path.clone(), asset, load_error, window, cx);
        self.share = share;
        self.focus_handle = focus_handle;
        lock(&history).clear();
        self.history = history;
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
            replacing: None,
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

    /// What the fields say, as it is saved. `Err` when it cannot be.
    fn build_asset(&self, cx: &App) -> Result<TraitAsset, String> {
        tidy(self.typed_asset(cx))
    }

    /// What the fields say, also when it is no trait yet.
    fn typed_asset(&self, cx: &App) -> TraitAsset {
        // A type as typed: `settle` reads it.
        let typed = |input: &Entity<InputState>| TypeRef::path(input_value(input, cx));
        let methods = self.methods.iter().map(|method| TraitMethod {
            name: input_value(&method.name, cx),
            signature: MethodSignature {
                params: method
                    .params
                    .iter()
                    .map(|parameter| MethodParam {
                        name: input_value(&parameter.name, cx),
                        type_ref: typed(&parameter.type_ref),
                    })
                    .collect(),
                return_type: typed(&method.return_type),
            },
            default_body: Some(input_value(&method.default_body, cx)),
            doc: Some(input_value(&method.doc, cx)),
        });
        settle(TraitAsset {
            schema_version: ui_types_common::TRAIT_SCHEMA_VERSION,
            type_kind: TypeKind::Trait,
            id: self.id.clone(),
            name: input_value(&self.name, cx),
            display_name: input_value(&self.display_name, cx),
            description: Some(input_value(&self.description, cx)),
            supertraits: input_value(&self.supertraits, cx)
                .lines()
                .map(str::to_owned)
                .collect(),
            methods: methods.collect(),
            meta: self.meta.clone(),
        })
    }

    /// Hold `asset` instead of what the form has, as one step of undo, and save
    /// it.
    fn take_asset(&mut self, asset: TraitAsset, window: &mut Window, cx: &mut Context<Self>) {
        // Typing not noted yet is an edit of its own.
        self.record("TraitEditor.Undo.EditText", None, cx);
        // What keeps its name keeps its fields, and others' carets in them.
        let form = shared::form_of(&asset, &self.recorded);
        let before = Kept {
            // An id the first save gives is not taken back.
            id: self.id.clone().or_else(|| asset.id.clone()),
            meta: std::mem::replace(&mut self.meta, asset.meta.clone()),
        };
        self.id = asset.id.clone();
        self.show(form, shared::Show::Anew, window, cx);
        let after = Kept {
            id: asset.id,
            meta: asset.meta,
        };
        self.record_replaced(before, after, cx);
        self.save(cx);
    }

    /// Check the fields against the project's types and write them, off the UI
    /// thread. They stay unsaved until the file has them.
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.is_loading() {
            return;
        }
        if let Some(error) = &self.load_error {
            self.save_status = Some(Err(
                t!("TraitEditor.Error.SourceFailed", error = error).to_string()
            ));
            cx.notify();
            return;
        }
        let asset = match self.build_asset(cx) {
            Ok(mut asset) => {
                asset
                    .id
                    .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
                asset
            }
            Err(error) => {
                self.save_status = Some(Err(error));
                cx.notify();
                return;
            }
        };
        // The id it is written with, so a later save keeps it.
        self.id = asset.id.clone();

        let written = asset.clone();
        document_io::write(
            cx,
            self.file_path.clone(),
            move |path| write_trait(path, &written),
            move |editor, result, cx| {
                // What was typed meanwhile is not in the file.
                if result.is_ok() && editor.build_asset(cx).ok().as_ref() == Some(&asset) {
                    editor.dirty = false;
                    lock(&editor.history).mark_saved();
                }
                editor.save_status = Some(result);
                cx.notify();
            },
        );
        cx.notify();
    }

    fn reset_to_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asset = empty_asset(&self.file_path);
        self.replace(asset, None, window, cx);
        self.dirty = true;
        cx.notify();
    }
}

/// How the asset tools read and replace an open trait.
impl EditsAsset for TraitEditor {
    fn asset_path(&self) -> Option<&Path> {
        Some(&self.file_path)
    }

    fn asset_state(&self, cx: &App) -> OpenAssetState {
        if self.is_loading() {
            return OpenAssetState::Reading;
        }
        if let Some(why) = &self.load_error {
            return OpenAssetState::Unreadable(why.clone());
        }
        match crate::assistant::text_of(&self.typed_asset(cx)) {
            Ok(text) => OpenAssetState::Ready {
                text,
                saved: !self.dirty && self.replacing.is_none(),
                // A trait served read-only says so before anything is saved.
                save_failed: match &self.save_status {
                    Some(Err(why)) if self.dirty => Some(why.clone()),
                    _ => None,
                },
            },
            Err(why) => OpenAssetState::Unreadable(why),
        }
    }

    fn replace_asset(&mut self, text: &str, cx: &mut Context<Self>) -> Result<(), String> {
        if self.is_loading() || self.load_error.is_some() {
            return Err("its editor has not read it".to_owned());
        }
        let asset = serde_json::from_str(text).map_err(|error| error.to_string())?;
        self.replacing = Some(tidy(asset)?);
        cx.notify();
        Ok(())
    }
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
        let editor = v_flex()
            .size_full()
            .gap_4()
            .p_4()
            .overflow_y_scroll()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child(t!("TraitEditor.Heading").to_string()),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(self.file_path.to_string_lossy().to_string()),
                            ),
                    )
                    .child(h_flex().gap_2().child(edit_menu).child(save_button)),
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
                            .danger()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_method(method_index, window, cx)
                            }));
                        let add_parameter = Button::new(format!("add-param-{method_index}"))
                            .label(t!("TraitEditor.AddParameter").to_string())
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
            .child(editor)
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

/// `asset` as a save writes it: names and texts without the space around them,
/// and each type as its text says. What is wrong in it stays.
fn settle(mut asset: TraitAsset) -> TraitAsset {
    let trim = |text: &mut String| *text = text.trim().to_owned();
    let read = |type_ref: &mut TypeRef| {
        if let Ok(read) = parse_type_ref(&format_type_ref(type_ref)) {
            *type_ref = read;
        }
    };
    trim(&mut asset.name);
    trim(&mut asset.display_name);
    asset.description = asset.description.and_then(non_empty);
    asset.supertraits.iter_mut().for_each(trim);
    asset.supertraits.retain(|line| !line.is_empty());
    for method in &mut asset.methods {
        trim(&mut method.name);
        for parameter in &mut method.signature.params {
            trim(&mut parameter.name);
            read(&mut parameter.type_ref);
        }
        read(&mut method.signature.return_type);
        method.doc = method.doc.take().and_then(non_empty);
        method.default_body = method.default_body.take().and_then(non_empty);
    }
    if asset.meta.is_null() {
        asset.meta = serde_json::Value::Object(Default::default());
    }
    asset
}

/// [`settle`], and `Err` when that is no trait that can be saved.
pub(crate) fn tidy(asset: TraitAsset) -> Result<TraitAsset, String> {
    let asset = settle(asset);
    validate_name(&asset.name).map_err(|error| error.to_string())?;
    if asset.display_name.is_empty() {
        return Err(t!("TraitEditor.Error.DisplayNameEmpty").to_string());
    }

    let mut method_names = HashSet::new();
    for (method_index, method) in asset.methods.iter().enumerate() {
        validate_name(&method.name).map_err(|error| {
            t!(
                "TraitEditor.Error.Method",
                number = method_index + 1,
                error = error.to_string()
            )
            .to_string()
        })?;
        if !method_names.insert(method.name.clone()) {
            return Err(t!(
                "TraitEditor.Error.DuplicateMethod",
                name = method.name.clone()
            )
            .to_string());
        }

        let mut parameter_names = HashSet::new();
        for (param_index, parameter) in method.signature.params.iter().enumerate() {
            validate_name(&parameter.name).map_err(|error| {
                t!(
                    "TraitEditor.Error.ParameterName",
                    method = method.name.clone(),
                    number = param_index + 1,
                    error = error.to_string()
                )
                .to_string()
            })?;
            if !parameter_names.insert(parameter.name.clone()) {
                return Err(t!(
                    "TraitEditor.Error.DuplicateParameter",
                    parameter = parameter.name.clone(),
                    method = method.name.clone()
                )
                .to_string());
            }
            parse_type_ref(&format_type_ref(&parameter.type_ref)).map_err(|error| {
                t!(
                    "TraitEditor.Error.ParameterType",
                    method = method.name.clone(),
                    parameter = parameter.name.clone(),
                    error = error
                )
                .to_string()
            })?;
        }

        parse_type_ref(&format_type_ref(&method.signature.return_type)).map_err(|error| {
            t!(
                "TraitEditor.Error.ReturnType",
                method = method.name.clone(),
                error = error
            )
            .to_string()
        })?;
    }
    Ok(asset)
}

fn non_empty(value: String) -> Option<String> {
    let value = value.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

/// Write `asset` to `path` if it is valid among the project's types. Blocks:
/// not for the UI thread.
fn write_trait(path: &std::path::Path, asset: &TraitAsset) -> Result<(), String> {
    let index = load_type_index_for_asset(path)?;
    ui_types_common::validate_trait(asset, &index)
        .map_err(|error| t!("TraitEditor.Error.Invalid", error = error.to_string()).to_string())?;
    let bytes = serde_json::to_vec_pretty(asset).map_err(|error| {
        t!("TraitEditor.Error.Serialize", error = error.to_string()).to_string()
    })?;
    engine_fs::virtual_fs::save_file(path, &bytes)
        .map_err(|error| t!("TraitEditor.Error.Save", error = error.to_string()).to_string())
}

pub(crate) fn load_type_index_for_asset(
    file_path: &std::path::Path,
) -> Result<ui_types_common::TypeIndex, String> {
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
        .font_weight(FontWeight::BOLD)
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
}
