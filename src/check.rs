//! What a trait file may hold: one check, for the form's Save and for tools
//! that replace a file's contents.
//!
//! A supertrait or a name that the file already had is left alone, so that what
//! is already wrong does not stop an edit of something else.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use pulsar_traits::{TraitDb, TraitIndex};
use ui_types_common::{validate_name, TraitAsset, TypeRef, PRIMITIVES};

/// Why contents are refused. The form says it in its language
/// ([`Refusal::shown`] is in the editor); tools get the [`fmt::Display`] text,
/// which names the place in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Name(String),
    DisplayNameEmpty,
    MethodName {
        method: usize,
        error: String,
    },
    MethodTwice {
        method: usize,
        name: String,
    },
    ParameterName {
        method: usize,
        name: String,
        parameter: usize,
        error: String,
    },
    ParameterTwice {
        method: usize,
        name: String,
        parameter: usize,
        twice: String,
    },
    /// A parameter's type, or with none the return type.
    Type {
        method: usize,
        name: String,
        parameter: Option<(usize, String)>,
        error: String,
    },
    NameInUse(String),
    SupertraitBlank(usize),
    SupertraitTwice {
        at: usize,
        reference: String,
    },
    NoSuchTrait {
        at: usize,
        reference: String,
    },
    ExtendsItself {
        at: usize,
        reference: String,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(error) => write!(f, "name: {error}"),
            Self::DisplayNameEmpty => f.write_str("displayName: must not be empty"),
            Self::MethodName { method, error } => write!(f, "methods[{method}].name: {error}"),
            Self::MethodTwice { method, name } => {
                write!(f, "methods[{method}].name: `{name}` is given twice")
            }
            Self::ParameterName {
                method,
                parameter,
                error,
                ..
            } => {
                write!(
                    f,
                    "methods[{method}].signature.params[{parameter}].name: {error}"
                )
            }
            Self::ParameterTwice {
                method,
                parameter,
                twice,
                ..
            } => write!(
                f,
                "methods[{method}].signature.params[{parameter}].name: `{twice}` is given twice"
            ),
            Self::Type {
                method,
                parameter: Some((parameter, _)),
                error,
                ..
            } => {
                write!(
                    f,
                    "methods[{method}].signature.params[{parameter}].type: {error}"
                )
            }
            Self::Type { method, error, .. } => {
                write!(f, "methods[{method}].signature.return: {error}")
            }
            Self::NameInUse(name) => write!(f, "name: another trait is called `{name}`"),
            Self::SupertraitBlank(at) => write!(f, "supertraits[{at}]: must not be blank"),
            Self::SupertraitTwice { at, reference } => {
                write!(f, "supertraits[{at}]: `{reference}` is listed twice")
            }
            Self::NoSuchTrait { at, reference } => {
                write!(f, "supertraits[{at}]: there is no trait `{reference}`")
            }
            Self::ExtendsItself { at, reference } => {
                write!(
                    f,
                    "supertraits[{at}]: with `{reference}` the trait extends itself"
                )
            }
        }
    }
}

/// Why `ty` cannot be a type. A path is any Rust path and is not looked up.
fn type_problem(ty: &TypeRef) -> Option<String> {
    match ty {
        TypeRef::Primitive { name } if !PRIMITIVES.contains(&name.as_str()) => {
            Some(format!("`{name}` is not a primitive type"))
        }
        TypeRef::Path { path } if path.trim().is_empty() => Some("the type is empty".to_owned()),
        TypeRef::AliasRef { alias } => validate_name(alias).err().map(|e| e.to_string()),
        _ => None,
    }
}

/// What the file can be checked for by itself.
pub(crate) fn check_shape(asset: &TraitAsset) -> Result<(), Refusal> {
    validate_name(&asset.name).map_err(|e| Refusal::Name(e.to_string()))?;
    if asset.display_name.trim().is_empty() {
        return Err(Refusal::DisplayNameEmpty);
    }
    let mut methods = HashSet::new();
    for (method, item) in asset.methods.iter().enumerate() {
        let name = item.name.clone();
        validate_name(&name).map_err(|e| Refusal::MethodName {
            method,
            error: e.to_string(),
        })?;
        if !methods.insert(item.name.as_str()) {
            return Err(Refusal::MethodTwice { method, name });
        }
        let mut params = HashSet::new();
        for (parameter, param) in item.signature.params.iter().enumerate() {
            validate_name(&param.name).map_err(|e| Refusal::ParameterName {
                method,
                name: name.clone(),
                parameter,
                error: e.to_string(),
            })?;
            if !params.insert(param.name.as_str()) {
                return Err(Refusal::ParameterTwice {
                    method,
                    name,
                    parameter,
                    twice: param.name.clone(),
                });
            }
            if let Some(error) = type_problem(&param.type_ref) {
                return Err(Refusal::Type {
                    method,
                    name,
                    parameter: Some((parameter, param.name.clone())),
                    error,
                });
            }
        }
        if let Some(error) = type_problem(&item.signature.return_type) {
            return Err(Refusal::Type {
                method,
                name,
                parameter: None,
                error,
            });
        }
    }
    Ok(())
}

/// The project's traits, with what the engine and the plugins bring.
pub(crate) fn project_traits(root: &Path) -> TraitIndex {
    TraitIndex::load(root).unwrap_or_else(|_| TraitIndex::live(root))
}

/// What `asset`, which replaces `before`, is checked for against the other
/// traits.
pub(crate) fn check_references(
    asset: &TraitAsset,
    before: Option<&TraitAsset>,
    traits: &TraitDb,
) -> Result<(), Refusal> {
    let own = asset.id.as_deref();
    if before.is_none_or(|before| before.name != asset.name)
        && traits
            .traits()
            .any(|other| other.name == asset.name && Some(other.id.as_str()) != own)
    {
        return Err(Refusal::NameInUse(asset.name.clone()));
    }
    let mut seen = HashSet::new();
    for (at, supertrait) in asset.supertraits.iter().enumerate() {
        let reference = supertrait.trim();
        if reference.is_empty() {
            return Err(Refusal::SupertraitBlank(at));
        }
        let text = reference.to_owned();
        if !seen.insert(reference) {
            return Err(Refusal::SupertraitTwice {
                at,
                reference: text,
            });
        }
        if own == Some(reference) {
            return Err(Refusal::ExtendsItself {
                at,
                reference: text,
            });
        }
        if before.is_some_and(|b| b.supertraits.iter().any(|old| old.trim() == reference)) {
            continue;
        }
        let Some(found) = traits.resolve(reference) else {
            return Err(Refusal::NoSuchTrait {
                at,
                reference: text,
            });
        };
        let itself = own.is_some_and(|own| {
            found.id == own || traits.ancestors(&found.id).iter().any(|a| a == own)
        });
        if itself {
            return Err(Refusal::ExtendsItself {
                at,
                reference: text,
            });
        }
    }
    Ok(())
}
