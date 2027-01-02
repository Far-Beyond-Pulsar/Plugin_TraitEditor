# Trait Editor

Edit traits: sets of methods that a class can have, such as Damageable or Interactable.

## Getting started

In **Files**, right-click, choose **New** and pick **Trait Definition**. Double-click the file to open it. The form lets you set the name, description, supertraits and methods. Several people can edit one trait at once.

Example traits are shown read-only in the plugin's folder.

## What you need

Pulsar. The plugin comes with the engine and is on by default, so there is nothing to install. A project can turn it off in its `Pulsar.toml`:

```toml
[plugins]
"pulsar.trait_editor" = false
```

## What it does

A trait is a set of methods a class can implement, such as Damageable or
Interactable. This plugin opens a `.trait.json` file as a form: its name,
description, supertraits and methods, each with its parameters, return type and
optional default body. It edits the engine's own schema
(`ui_types_common::TraitAsset`) and writes through the engine's file system, so
local and remote projects work the same way. Several people can edit one trait
at the same time.

It is an editor tool (`editor_only`): a game never links it. Traits themselves
belong to the engine; this plugin only edits their files.

It is not [Plugin_Trait](https://github.com/Far-Beyond-Pulsar/Plugin_Trait), an
earlier trait editor that Pulsar-Native does not use.

## For developers

`pulsar.trait_editor` ("Trait Editor") is a plugin of
[Pulsar-Native](https://github.com/Far-Beyond-Pulsar/Pulsar-Native), which
vendors this repository as a git submodule at `plugins/vendor/trait_editor`. A
project turns it on or off in its `Pulsar.toml` (`[plugins]`).

### Layout

| Path | What |
|---|---|
| `src/lib.rs` | The plugin and its file type |
| `src/editor.rs`, `src/editor/shared.rs` | The editor, and shared editing |
| `examples_assets/examples/` | Example traits (Damageable, Interactable, Lootable), shown read-only in the editor |

### Building and testing

This plugin's crates are members of Pulsar-Native's workspace (their
dependencies are `workspace = true`), so it builds only inside a Pulsar-Native
checkout:

```bash
git clone --recursive https://github.com/Far-Beyond-Pulsar/Pulsar-Native
cd Pulsar-Native
cargo check -p trait_editor_plugin --tests
cargo test -p trait_editor_plugin
```

A change that spans this plugin and Pulsar-Native merges dependency-first:
merge here, re-pin `plugins/vendor/trait_editor` in Pulsar-Native to this
repository's `main`, then merge the Pulsar-Native PR (Pulsar-Native's
`.agents/CRATES.md`, "Submodule pins").
