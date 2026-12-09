//! TST-041's HUD check: every window the HUD opens resolves its layout, and every control path the client
//! binds in it resolves to a control of the expected kind (Q-1242, Q-1243, Q-1275, Q-1276).
//!
//! The bindings, their marks (HUD-007) and the composition of their paths with the profile's `ids` (HUD-008,
//! per-nation values of HUD-002 included) come from `cs_profile::engine::ui_bindings`, the per-window binding
//! list the client resolves at run time, so the check and the client cannot disagree. Bindings that depend on the
//! player are expanded for each nation the profile offers (with that nation's layout and `ids` values) and, for
//! the windows the binding list says depend on the class, for each class.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::{
        self, Layout,
        registry::{self, Placement},
    },
    table::{KeyRef, Table as DataTable, Value},
};
use cs_pack_core::AssetKind;
use cs_profile::{
    MAX_FILE_BYTES, Profile, ProfileSource, SourceError,
    engine::{
        front::CreationTables,
        hud::{self, Action, ActionArgument, WindowRole},
        ui_bindings::{self, Kind, Requirement, WindowTable},
    },
};
use toml::Table;

use super::read_client_asset;
use crate::content::{ContentBundle, ContentDiagnostics, ContentProblem, ServerProfileSource};

/// `tables` holds every table of the release, client-role ones included: the window table reads the client
/// tables (world map pages and the like) that the client binds controls from.
pub(super) fn check(
    bundle: &ContentBundle,
    tables: &BTreeMap<String, DataTable>,
    diagnostics: &mut ContentDiagnostics,
) {
    let source = ServerProfileSource(&bundle.resolver);
    // The profile loader treats an unreadable registry as empty. Check its actual release entry.
    if let Err(error) = source.read(registry::ASSET_ID, MAX_FILE_BYTES).and_then(|bytes| {
        registry::read(&bytes)
            .map(|_| ())
            .map_err(|error| SourceError::Io {
                id: registry::ASSET_ID.to_owned(),
                message: error.to_string(),
            })
    }) && !matches!(error, SourceError::NotFound(_))
    {
        diagnostics.problems.push(ContentProblem::asset(
            registry::ASSET_ID,
            format!("TST-041 HUD: {error}"),
        ));
        return;
    }
    // The HUD windows the profile configures must exist, whether or not the HUD's defaults name them.
    let configured: BTreeSet<String> = source
        .read(hud::FILE, MAX_FILE_BYTES)
        .ok()
        .and_then(|bytes| toml::from_slice::<Table>(&bytes).ok())
        .and_then(|doc| Some(doc.get("windows")?.as_table()?.keys().cloned().collect()))
        .unwrap_or_default();
    // Client-role layouts are read too: the operator's store holds every blob of the release.
    let mut read_layout = |asset: &str| {
        read_client_asset(&bundle.resolver, asset, AssetKind::Layout)
            .and_then(|bytes| layout::read(&bytes).map_err(|error| error.to_string()))
    };
    check_windows(&bundle.profile, configured, tables, &mut read_layout, diagnostics);
}

/// The checks behind [check], on a loaded profile, the HUD windows its HUD file configures, the release's
/// tables and a layout reader.
fn check_windows(
    profile: &Profile,
    configured: BTreeSet<String>,
    tables: &BTreeMap<String, DataTable>,
    read_layout: &mut dyn FnMut(&str) -> Result<Layout, String>,
    diagnostics: &mut ContentDiagnostics,
) {
    let front = profile.front_data();
    let registry = &front.windows;
    let bindings = WindowTable::new(profile, tables);

    // The windows the HUD opens must have a registry entry (HUD-001, the `window:` actions and task-bar and
    // command destinations). Every other window of the binding list is checked where the registry has it.
    let mut opened = destinations(profile);
    opened.extend(
        WindowRole::ALL
            .iter()
            .map(|role| role.name())
            .chain(["inventory", "status", "mail", "message_box"])
            .filter(|name| registry.contains_key(*name))
            .map(str::to_owned),
    );
    opened.extend(configured);
    let mut names = opened.clone();
    names.extend(
        bindings
            .names()
            .filter(|name| registry.contains_key(*name))
            .map(str::to_owned),
    );

    let nations = front.creation.nation_ids();
    let classes = classes_by_nation(&front.creation, &nations);
    let mut layouts: BTreeMap<String, Result<Layout, String>> = BTreeMap::new();
    for name in names {
        let Some(window) = registry.get(&name) else {
            if opened.contains(&name) {
                diagnostics
                    .problems
                    .push(window_problem(&name, "missing window registry entry"));
            }
            continue;
        };
        // The binding list says which windows depend on the playing class; the others are expanded once per
        // nation.
        let class_dependent = bindings.depends_on_class(&name);
        let widths = match &window.place {
            Placement::ByWidth(variants) => variants.as_slice(),
            _ => &[],
        };
        let mut missing = Missing::default();
        for &nation in &nations {
            let base = window
                .layout
                .as_ref()
                .and_then(|layout| layout.for_nation(nation));
            let variants: BTreeSet<_> = base
                .into_iter()
                .chain(widths.iter().map(|v| v.layout.as_str()))
                .collect();
            if variants.is_empty() || (base.is_none() && widths.iter().all(|v| v.min_width != 0)) {
                diagnostics.problems.push(window_problem(
                    &name,
                    &format!("missing layout for nation {nation}"),
                ));
            }
            for asset in variants {
                let layout = layouts
                    .entry(asset.to_owned())
                    .or_insert_with(|| read_layout(asset));
                let layout = match layout {
                    Ok(layout) => layout,
                    Err(error) => {
                        diagnostics.problems.push(ContentProblem::asset(
                            asset,
                            format!("TST-041 HUD: window {name}, nation {nation}: {error}"),
                        ));
                        continue;
                    }
                };
                if class_dependent {
                    for &class in classes.get(&nation).map_or(&[][..], Vec::as_slice) {
                        let expanded = bindings.expand_for_class(&name, nation, Some(class), &layout.root);
                        missing.record(asset, nation, Some(class), &expanded);
                    }
                } else {
                    let expanded = bindings.expand_for_class(&name, nation, None, &layout.root);
                    missing.record(asset, nation, None, &expanded);
                }
            }
        }
        missing.report(&name, diagnostics);
    }
}

/// One binding of a window in one layout: the layout asset, the canonical path, the kind and the mark.
/// The asset, path, kind and requirement of a binding, and whether the lookup found a control of another kind
/// (HUD-008, Q-1672).
type BindingKey = (String, String, Kind, Requirement, bool);

/// The classes a player of each nation can be (GST-110: `classes.nation`, null for any nation). A
/// class-dependent window is checked only against the playing classes of the nation whose layout it shows.
fn classes_by_nation(creation: &CreationTables, nations: &[u32]) -> BTreeMap<u32, Vec<u16>> {
    let rows: Vec<(u16, Option<u32>)> = match creation.table("classes") {
        Some(table) => table
            .rows()
            .filter_map(|row| {
                let KeyRef::U32(id) = row.key() else {
                    return None;
                };
                let nation = match row.get("nation") {
                    Some(Value::UInt(nation)) => Some(u32::try_from(nation).ok()?),
                    _ => None,
                };
                Some((u16::try_from(id).ok()?, nation))
            })
            .collect(),
        None => creation
            .class_ids()
            .into_iter()
            .filter_map(|class| Some((u16::try_from(class).ok()?, None)))
            .collect(),
    };
    nations
        .iter()
        .map(|&nation| {
            let classes = rows
                .iter()
                .filter(|(_, only)| only.is_none_or(|only| only == nation))
                .map(|&(class, _)| class)
                .collect();
            (nation, classes)
        })
        .collect()
}

/// The nations, and per nation the classes (`None` when the window does not depend on the class), a binding is
/// unresolved for.
type Players = BTreeMap<u32, BTreeSet<Option<u16>>>;

/// Unresolved bindings of one window, with the nations and classes each one is unresolved for.
#[derive(Default)]
struct Missing {
    bindings: BTreeMap<BindingKey, Players>,
}

impl Missing {
    fn record(
        &mut self,
        asset: &str,
        nation: u32,
        class: Option<u16>,
        expanded: &ui_bindings::Expanded<Vec<usize>>,
    ) {
        for binding in &expanded.bindings {
            // HUD-007: a control the window only hides is looked up but never reported.
            if binding.node.is_some() || binding.requirement == Requirement::HideOnly {
                continue;
            }
            self.bindings
                .entry((
                    asset.to_owned(),
                    binding.path.clone(),
                    binding.kind,
                    binding.requirement,
                    binding.wrong_kind,
                ))
                .or_default()
                .entry(nation)
                .or_default()
                .insert(class);
        }
    }

    fn report(self, window: &str, diagnostics: &mut ContentDiagnostics) {
        for ((asset, path, kind, requirement, wrong_kind), players) in self.bindings {
            let mark = match requirement {
                Requirement::Required => "required control".to_owned(),
                Requirement::Run => "first element of the run".to_owned(),
                Requirement::Optional { rule } => format!("optional control ({rule})"),
                Requirement::HideOnly => continue,
            };
            let players = players
                .into_iter()
                .map(|(nation, classes)| {
                    let classes: Vec<_> = classes
                        .into_iter()
                        .flatten()
                        .map(|class| class.to_string())
                        .collect();
                    match classes.as_slice() {
                        [] => format!("nation {nation}"),
                        [class] => format!("nation {nation} class {class}"),
                        _ => format!("nation {nation} classes {}", classes.join(", ")),
                    }
                })
                .collect::<Vec<_>>()
                .join("; ");
            // Q-1672: a control found with another kind is reported as such, not as missing.
            let outcome = if wrong_kind {
                "has the wrong kind"
            } else {
                "did not resolve"
            };
            let problem = ContentProblem::asset(
                asset,
                format!("TST-041 HUD: window {window}: {mark} {path} ({kind:?}) {outcome}, for {players}"),
            );
            if requirement.is_error() {
                diagnostics.problems.push(problem);
            } else {
                diagnostics.warnings.push(problem);
            }
        }
    }
}

// Matches the profile-driven open actions collected by cs_client::hud::window_destinations.
fn destinations(profile: &Profile) -> BTreeSet<String> {
    let destination = |action, arg| match (action, arg) {
        (Action::Window | Action::WindowOpen | Action::WindowKeep, Some(ActionArgument::Text(window))) => {
            Some(window)
        }
        (Action::ConfirmWindow, Some(ActionArgument::ConfirmWindow(arg))) => Some(arg.window),
        _ => None,
    };
    hud::taskbar_buttons(profile)
        .into_iter()
        .filter_map(|row| destination(row.action, row.arg))
        .chain(
            hud::commands(profile)
                .into_iter()
                .filter_map(|row| destination(row.action, row.arg)),
        )
        .chain(
            cs_profile::engine::merchant_profile::preview_store_action(profile)
                .and_then(|row| destination(row.action, row.arg)),
        )
        .chain(
            profile
                .front_data()
                .bindings
                .iter()
                .flatten()
                .filter_map(|binding| binding.action.strip_prefix("window:").map(str::to_owned)),
        )
        // The HUD opens the clan tab of the status window (INP-030, CSC-020).
        .map(|name| if name == "clan" { "status".to_owned() } else { name })
        .collect()
}

fn window_problem(name: &str, detail: &str) -> ContentProblem {
    ContentProblem::asset(
        registry::ASSET_ID,
        format!("TST-041 HUD: window {name}: {detail}"),
    )
}
