//! TST-041's window binding check (Q-1242, Q-1243, Q-1275, Q-1276): marks per specs/29 HUD-007, paths per
//! HUD-008, player-dependent bindings per nation and class, client-role layouts and tables.

use std::collections::BTreeMap;

use cs_pack_core::{AssetKind, Role};
use cs_server::{config::ServerConfig, content};
use tempfile::TempDir;

use super::super::{ReleaseOverrides, build_synthetic_release};

/// A layout node: a control, or a group with children.
pub(super) enum N {
    C(&'static str, &'static str),
    G(&'static str, Vec<N>),
}

use N::{C, G};

fn emit(out: &mut String, table: &str, node: &N) {
    let (id, kind) = match node {
        C(id, kind) => (*id, *kind),
        G(id, _) => (*id, "window"),
    };
    // Kinds with required fields get them; the others (button, progress, window) need none.
    let spec = match kind {
        "text" => "kind = 'text'\nfont = { role = 'fixture', size = 12 }".to_owned(),
        "area" => "kind = 'area'\narea_kind = 'fixture'".to_owned(),
        "image" => "kind = 'image'\ntexture = 'ui/fixture.ktx2'\nuv = [0.0, 0.0, 10.0, 10.0]".to_owned(),
        other => format!("kind = '{other}'"),
    };
    out.push_str(&format!(
        "\n[[{table}]]\nid = '{id}'\nrect = [0, 0, 10, 10]\n{spec}\n"
    ));
    if let G(_, children) = node {
        let table = format!("{table}.children");
        for child in children {
            emit(out, &table, child);
        }
    }
}

/// A layout source with these root children.
pub(super) fn layout(children: &[N]) -> String {
    let mut out = String::from(
        "format = 1\ndesign_size = [100, 100]\n[root]\nkind = 'window'\nrect = [0, 0, 100, 100]\n",
    );
    for child in children {
        emit(&mut out, "root.children", child);
    }
    out
}

/// Every control the HUD-001 `hp_bar` binds, except those named in `without`.
fn hp_bar(without: &[&str]) -> String {
    hp_bar_with(without, Vec::new())
}

/// [hp_bar], with `extra` controls added at the root.
fn hp_bar_with(without: &[&str], extra: Vec<N>) -> String {
    let controls = [
        C("Progress_HP", "progress"),
        C("Progress_MSP", "progress"),
        C("Progress_HP_slow", "progress"),
        C("Progress_HP_drop", "progress"),
        C("Progress_HP_lasting", "progress"),
        C("Text_HP", "text"),
        C("Text_MSP", "text"),
        C("text_level", "text"),
        C("text_id", "text"),
        C("text_zoneid", "text"),
        C("text_position", "text"),
        C("btn_maximize", "button"),
        C("area_HPBar", "area"),
        C("img_mail_normal", "image"),
        C("img_mail_on", "image"),
        G("group_minimap", Vec::new()),
    ];
    layout(
        &controls
            .into_iter()
            .filter(|node| !matches!(node, C(id, _) | G(id, _) if without.contains(id)))
            .chain(extra)
            .collect::<Vec<_>>(),
    )
}

#[derive(Default)]
struct Case {
    parts: &'static [&'static str],
    files: Vec<(&'static str, &'static str)>,
    windows: &'static str,
    layouts: Vec<(&'static str, String)>,
    roles: Vec<(&'static str, Role)>,
    /// Packaged in place of a file of `files`, which the builder loads without the release's tables (and so
    /// with only nation 1).
    replace: Vec<(&'static str, &'static str)>,
}

#[derive(Debug)]
struct Found {
    errors: Vec<String>,
    warnings: Vec<String>,
}

impl Found {
    fn mentions(&self, text: &str) -> bool {
        self.errors
            .iter()
            .chain(&self.warnings)
            .any(|line| line.contains(text))
    }

    fn error(&self, text: &str) -> bool {
        self.errors.iter().any(|line| line.contains(text))
    }

    fn warning(&self, text: &str) -> bool {
        self.warnings.iter().any(|line| line.contains(text))
    }
}

fn check(case: Case) -> Found {
    let parts = std::iter::once("looks")
        .chain(case.parts.iter().copied())
        .map(|part| format!("'{part}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let manifest =
        format!("name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.22'\n[parts]\nvalues = [{parts}]\n");
    let mut files: BTreeMap<&'static str, &str> = case.files.iter().copied().collect();
    files.insert("profile/profile.toml", &manifest);
    files.insert("profile/ui/windows.toml", case.windows);
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: files,
        extra_assets: case
            .layouts
            .into_iter()
            .map(|(id, source)| (id, (AssetKind::Layout, Role::Client, source.into_bytes())))
            .collect(),
        asset_roles: case.roles.into_iter().collect(),
        replace_assets: case
            .replace
            .into_iter()
            .map(|(id, source)| (id, source.as_bytes().to_vec()))
            .collect(),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let path = super::config(&release, &work);
    let cfg = ServerConfig::load(Some(&path), &[]).unwrap();
    let report = content::check_content(&cfg.content).unwrap();
    let hud = |problems: Vec<content::ContentProblem>| {
        problems
            .into_iter()
            .map(|problem| problem.to_string())
            .filter(|line| line.contains("TST-041 HUD:"))
            .collect::<Vec<_>>()
    };
    let other: Vec<_> = report
        .problems
        .iter()
        .filter(|problem| !problem.message.starts_with("TST-041"))
        .collect();
    assert!(other.is_empty(), "{other:?}");
    Found {
        errors: hud(report.problems),
        warnings: hud(report.warnings),
    }
}

const HP_WINDOW: &str = "[hp_bar]\nlayout = 'ui/hp.cslayout'\n";

#[test]
fn t_tst_041_hud_required_optional_and_mapped_bindings_follow_their_marks() {
    let found = check(Case {
        parts: &["hud"],
        files: vec![(
            "profile/hud.toml",
            "[windows.hp_bar.ids]\ntext_position = ''\nProgress_HP_drop = 'fixture_drop'\n",
        )],
        windows: HP_WINDOW,
        layouts: vec![(
            "ui/hp.cslayout",
            hp_bar(&[
                "Progress_HP",
                "Progress_HP_slow",
                "Progress_HP_drop",
                "text_position",
            ]),
        )],
        ..Case::default()
    });
    // A required path: an error naming the window, the path and the layout.
    assert!(
        found.error(
            "ui/hp.cslayout: TST-041 HUD: window hp_bar: required control Progress_HP (Progress) did not resolve, for nation 1"
        ),
        "{found:?}"
    );
    // An optional path (HUD-021): a warning citing its rule, not an error.
    assert!(
        found
            .warning("window hp_bar: optional control (HUD-021) Progress_HP_slow (Progress) did not resolve"),
        "{found:?}"
    );
    assert!(!found.error("Progress_HP_slow"), "{found:?}");
    // HUD-007 rule 4 (Q-1243): an explicit mapping is required, even of an optional control.
    assert!(
        found.error("window hp_bar: required control Progress_HP_drop (Progress) did not resolve"),
        "{found:?}"
    );
    // HUD-007 rule 1: an empty `ids` value leaves the binding unused: not looked up, not reported.
    assert!(!found.mentions("text_position"), "{found:?}");
    assert_eq!(found.errors.len(), 2, "{found:?}");
}

#[test]
fn t_tst_041_hud_a_control_of_the_wrong_kind_is_reported_as_such() {
    // Q-1672 (HLP-001, HUD-008): the journal's `txt_talk` exists but is a button, so it is reported as of the
    // wrong kind rather than as missing; `tree_list`, of the right kind, is not reported.
    let found = check(Case {
        parts: &["hud"],
        files: vec![("profile/hud.toml", "")],
        windows: "[helper]\nlayout = 'ui/helper.cslayout'\n",
        layouts: vec![(
            "ui/helper.cslayout",
            layout(&[C("txt_talk", "button"), C("tree_list", "tree")]),
        )],
        ..Case::default()
    });
    let talk: Vec<_> = found
        .errors
        .iter()
        .filter(|line| line.contains(" txt_talk "))
        .collect();
    assert_eq!(talk.len(), 1, "{found:?}");
    assert!(
        talk[0].contains("TST-041 HUD: window helper: required control txt_talk (")
            && talk[0].ends_with(") has the wrong kind, for nation 1"),
        "{found:?}"
    );
    assert!(!found.mentions("tree_list"), "{found:?}");
}

#[test]
fn t_tst_041_hud_complete_window_has_no_problem_and_paths_compose_with_ids() {
    // HUD-008: `text_level` maps to a path from the window root.
    let found = check(Case {
        parts: &["hud"],
        files: vec![(
            "profile/hud.toml",
            "[windows.hp_bar.ids]\ntext_level = 'vitals/level'\n",
        )],
        windows: HP_WINDOW,
        layouts: vec![(
            "ui/hp.cslayout",
            hp_bar(&["text_level"]).replace(
                "\n[[root.children]]\nid = 'Text_HP'",
                "\n[[root.children]]\nid = 'Vitals'\nrect = [0, 0, 10, 10]\nkind = 'window'\n\
                 [[root.children.children]]\nid = 'Level'\nrect = [0, 0, 10, 10]\nkind = 'text'\n\
                 font = { role = 'fixture', size = 12 }\n\n[[root.children]]\nid = 'Text_HP'",
            ),
        )],
        ..Case::default()
    });
    assert!(found.errors.is_empty() && found.warnings.is_empty(), "{found:?}");
}

fn mail_row(id: &'static str, without: &str) -> N {
    G(
        id,
        [
            ("str_subject", "text"),
            ("str_sendretext", "text"),
            ("str_date", "text"),
            ("str_count", "text"),
            ("str_eliminateday", "text"),
            ("area_item", "area"),
            ("area_mail", "area"),
        ]
        .into_iter()
        .filter(|(child, _)| *child != without)
        .map(|(child, kind)| C(child, kind))
        .collect(),
    )
}

#[test]
fn t_tst_041_hud_runs_end_at_the_first_absent_index() {
    let found = check(Case {
        windows: "[mail]\nlayout = 'ui/mail.cslayout'\n",
        layouts: vec![(
            "ui/mail.cslayout",
            layout(&[
                // A run of three rows, then none: the run ends at group_mail03.
                G(
                    "group_receive_item",
                    vec![
                        mail_row("group_mail00", ""),
                        mail_row("group_mail01", "str_date"),
                        mail_row("group_mail02", ""),
                        mail_row("group_mail04", "str_subject"),
                    ],
                ),
                // A run whose first element is absent.
                G("group_remove_item", Vec::new()),
            ]),
        )],
        ..Case::default()
    });
    // Only an absent first element is an error.
    assert!(
        found.error(
            "window mail: first element of the run group_remove_item/group_remove_mail00 (Window) did not resolve, for nation 1"
        ),
        "{found:?}"
    );
    // An inner control of a found element carries its own mark (required).
    assert!(
        found.error(
            "window mail: required control group_receive_item/group_mail01/str_date (Text) did not resolve"
        ),
        "{found:?}"
    );
    // The rows found are otherwise complete, and nothing past the end of the run is bound.
    for path in [
        "group_mail00",
        "group_mail02",
        "group_mail03",
        "group_mail04",
        "group_mail01/str_subject",
        "group_remove_mail01",
    ] {
        assert!(!found.mentions(path), "{path}: {found:?}");
    }
}

fn fold_case(carriers: &'static str) -> Found {
    check(Case {
        parts: &["wkc"],
        files: vec![("profile/wkc.toml", carriers)],
        windows: "[event_strip_quest]\nlayout = 'ui/strip.cslayout'\n",
        layouts: vec![("ui/strip.cslayout", layout(&[]))],
        ..Case::default()
    })
}

#[test]
fn t_tst_041_hud_setting_gated_bindings_are_checked_only_when_selected() {
    // HUD-007 rule 3: the fold buttons are bound only for the styles `wkc.strip.fold_carriers` names.
    let off = fold_case("[wkc.strip]\nstyles = ['quest']\nfoldable = []\nfold_carriers = []\n");
    assert!(
        !off.mentions("btn_fold") && !off.mentions("btn_unfold"),
        "{off:?}"
    );
    assert!(
        off.error("window event_strip_quest: required control btn_item"),
        "{off:?}"
    );
    let on = fold_case("[wkc.strip]\nstyles = ['quest']\nfoldable = []\nfold_carriers = ['quest']\n");
    assert!(
        on.error(
            "window event_strip_quest: required control btn_fold (Button) did not resolve, for nation 1"
        ),
        "{on:?}"
    );
    assert!(
        on.error("window event_strip_quest: required control btn_unfold"),
        "{on:?}"
    );
}

const PLAYERS: [(&str, &str); 3] = [
    (
        "tables/nations.toml",
        "[[row]]\nid = 1\nname = 'nation.one'\n[[row]]\nid = 2\nname = 'nation.two'\n",
    ),
    (
        "tables/classes.toml",
        "[[row]]\nid = 1\nname = 'class.one'\n[[row]]\nid = 2\nname = 'class.two'\n",
    ),
    (
        "tables/skill_trees.toml",
        "[[row]]\nid = 1\nlabel = 'tree.one'\nclasses = [1]\nbutton = 0\n\
         [[row]]\nid = 2\nlabel = 'tree.two'\nclasses = [2]\nbutton = 1\n",
    ),
];

#[test]
fn t_tst_041_hud_player_dependent_bindings_are_checked_per_nation_and_class() {
    let found = check(Case {
        files: PLAYERS.to_vec(),
        windows: "[hp_bar]\nlayout = { 1 = 'ui/hp_one.cslayout', 2 = 'ui/hp_two.cslayout' }\n\
                  [skills]\nlayout = 'ui/skills.cslayout'\n",
        layouts: vec![
            ("ui/hp_one.cslayout", hp_bar(&[])),
            ("ui/hp_two.cslayout", hp_bar(&["Text_HP"])),
            (
                "ui/skills.cslayout",
                layout(&[C("tab_0", "button"), C("tab_2", "button")]),
            ),
        ],
        ..Case::default()
    });
    // Nation-dependent: the layout of nation 2 lacks the control; nation 1's has it.
    assert!(
        found.error(
            "ui/hp_two.cslayout: TST-041 HUD: window hp_bar: required control Text_HP (Text) did not resolve, for nation 2"
        ),
        "{found:?}"
    );
    assert!(!found.mentions("ui/hp_one.cslayout"), "{found:?}");
    // Class-dependent: tab 1 is class 2's tree. For class 1 it is only hidden (HUD-007 rule 2), so it is an
    // error for class 2 alone, in each nation.
    assert!(
        found.error(
            "window skills: required control tab_1 (Button) did not resolve, for nation 1 class 2; nation 2 class 2"
        ),
        "{found:?}"
    );
    assert!(!found.mentions("tab_0") && !found.mentions("tab_3"), "{found:?}");
}

#[test]
fn t_tst_041_hud_class_windows_are_checked_only_for_the_nations_classes() {
    // GST-110: a class with a `nation` is played only in that nation, one with none in every nation. Class 1
    // belongs to nation 1 and class 2 to nation 2; each nation's layout carries only its own class's tab, so
    // nothing is missing. Class 3 has no nation and its tab is in neither layout, so it is missing in both.
    let mut files = PLAYERS.to_vec();
    files[1] = (
        "tables/classes.toml",
        "[[row]]\nid = 1\nnation = 1\nname = 'class.one'\n[[row]]\nid = 2\nnation = 2\nname = 'class.two'\n\
         [[row]]\nid = 3\nname = 'class.three'\n",
    );
    files[2] = (
        "tables/skill_trees.toml",
        "[[row]]\nid = 1\nlabel = 'tree.one'\nclasses = [1]\nbutton = 0\n\
         [[row]]\nid = 2\nlabel = 'tree.two'\nclasses = [2]\nbutton = 1\n\
         [[row]]\nid = 3\nlabel = 'tree.three'\nclasses = [3]\nbutton = 2\n",
    );
    let found = check(Case {
        files,
        windows: "[skills]\nlayout = { 1 = 'ui/skills_one.cslayout', 2 = 'ui/skills_two.cslayout' }\n",
        layouts: vec![
            ("ui/skills_one.cslayout", layout(&[C("tab_0", "button")])),
            ("ui/skills_two.cslayout", layout(&[C("tab_1", "button")])),
        ],
        ..Case::default()
    });
    assert!(!found.mentions("tab_0") && !found.mentions("tab_1"), "{found:?}");
    assert!(found.mentions("tab_2"), "{found:?}");
    assert!(
        !found.mentions("class 1") && !found.mentions("class 2"),
        "{found:?}"
    );
}

#[test]
fn t_tst_041_hud_client_role_layouts_and_tables_are_checked() {
    // The release loop skips client-role assets. The check still opens the client-role layouts (every layout of
    // this fixture has role `client`) and the client-role tables the bindings come from (`world_map_pages`).
    let found = check(Case {
        files: vec![(
            "tables/world_map_pages.toml",
            "[[row]]\nid = 1\nkind = 'world'\ntitle = 'map.world'\ngroup = 'grp_fixture_world'\nnpc_marks = false\n",
        )],
        windows: "[world_map]\nlayout = 'ui/world_map.cslayout'\n[hp_bar]\nlayout = 'ui/hp.cslayout'\n",
        layouts: vec![
            ("ui/world_map.cslayout", layout(&[])),
            ("ui/hp.cslayout", hp_bar(&["text_id"])),
        ],
        roles: vec![("tables/world_map_pages.cstbl", Role::Client)],
        ..Case::default()
    });
    assert!(
        found.error(
            "ui/hp.cslayout: TST-041 HUD: window hp_bar: required control text_id (Text) did not resolve"
        ),
        "{found:?}"
    );
    assert!(
        found.error(
            "ui/world_map.cslayout: TST-041 HUD: window world_map: required control grp_fixture_world (Window) did not resolve, for nation 1"
        ),
        "{found:?}"
    );
}

/// A release with two nations whose `hp_bar` maps `text_id` per nation (HUD-002): nation 1 to `name_one`,
/// nation 2 to `name_two`. Each nation has its own layout; `two` lists the extra controls of nation 2's.
fn per_nation_ids(two: Vec<N>) -> Found {
    let mut files = PLAYERS.to_vec();
    // The builder's own profile load sees one nation; the packaged file maps both.
    files.push(("profile/hud.toml", "[windows.hp_bar.ids]\ntext_id = 'name_one'\n"));
    check(Case {
        parts: &["hud"],
        files,
        replace: vec![(
            "profile/hud.toml",
            "[windows.hp_bar.ids]\ntext_id = { 1 = 'name_one', 2 = 'name_two' }\n",
        )],
        windows: "[hp_bar]\nlayout = { 1 = 'ui/hp_one.cslayout', 2 = 'ui/hp_two.cslayout' }\n",
        layouts: vec![
            (
                "ui/hp_one.cslayout",
                hp_bar_with(&["text_id"], vec![C("name_one", "text")]),
            ),
            ("ui/hp_two.cslayout", hp_bar_with(&["text_id"], two)),
        ],
        ..Case::default()
    })
}

#[test]
fn t_tst_041_hud_per_nation_ids_are_checked_against_each_nations_layout() {
    // Nation 2's layout has nation 1's control, not its own: an error for nation 2 only (an explicit mapping
    // is `required`, Q-1243).
    let found = per_nation_ids(vec![C("name_one", "text")]);
    assert!(
        found.error(
            "ui/hp_two.cslayout: TST-041 HUD: window hp_bar: required control text_id (Text) did not resolve, for nation 2"
        ),
        "{found:?}"
    );
    assert!(!found.mentions("ui/hp_one.cslayout"), "{found:?}");
    assert_eq!(found.errors.len(), 1, "{found:?}");

    // Each nation's value resolves in its own layout: nothing to report.
    let found = per_nation_ids(vec![C("name_two", "text")]);
    assert!(found.errors.is_empty() && found.warnings.is_empty(), "{found:?}");
}

#[test]
fn t_tst_041_hud_class_dependence_comes_from_the_binding_list() {
    // `class_change` has no class tabs of its own: it is expanded per class because the binding list's
    // `depends_on_class` says so, while `hp_bar` is expanded once per nation.
    let found = check(Case {
        files: PLAYERS.to_vec(),
        windows: "[class_change]\nlayout = 'ui/class_change.cslayout'\n[hp_bar]\nlayout = 'ui/hp.cslayout'\n",
        layouts: vec![
            (
                "ui/class_change.cslayout",
                layout(&[
                    C("message", "text"),
                    C("warning", "text"),
                    C("info", "text"),
                    C("ok", "button"),
                    C("cancel", "button"),
                ]),
            ),
            ("ui/hp.cslayout", hp_bar(&["Text_MSP"])),
        ],
        ..Case::default()
    });
    assert!(
        found.error(
            "window class_change: required control accept (Button) did not resolve, for nation 1 classes 1, 2; nation 2 classes 1, 2"
        ),
        "{found:?}"
    );
    assert!(
        found
            .error("window hp_bar: required control Text_MSP (Text) did not resolve, for nation 1; nation 2"),
        "{found:?}"
    );
    assert_eq!(found.errors.len(), 2, "{found:?}");
}
