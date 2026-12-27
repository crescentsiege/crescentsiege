use std::collections::BTreeSet;

use crate::{Problem, Profile, ProfileValue as V, value_file};

use crate::engine::front::{Check, Checked};

pub(crate) fn validate(profile: &Profile, complete: bool, problems: &mut Vec<Problem>) {
    if let Some(role) = profile.str("blc.tips.role") {
        push(
            problems,
            Check::root("profile/ui/boards.toml").at("blc.tips.role").require(
                cs_formats::font::roles::valid_name(role),
                &format!("invalid font role {role:?}"),
            ),
        );
    }
    let at = Check::root("profile/ui/quests_party.toml");
    check_nation_ids(profile, complete, problems, &at);
    check_window_tables(profile, problems, &at);
    check_viewer_sections(profile, problems, &at);
    let faq = profile
        .get("nqp.helper.faq_view")
        .filter(|value| matches!(value, V::Record(_)));
    if let Some(faq) = faq {
        for key in ["group", "results", "tree", "line"] {
            push(
                problems,
                at.at("nqp.helper.faq_view")
                    .at(key)
                    .require(field_value(faq, key).is_some(), "required for a FAQ view"),
            );
        }
    }
    let mut sources = BTreeSet::new();
    for (index, row) in profile
        .list("nqp.helper.page_view")
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let from_faq = field_value(row, "from").is_some_and(|value| value == &V::Str("faq".into()));
        let item = at.at("nqp.helper.page_view").at(index);
        let tree = field_value(row, "tree").is_some();
        push(
            problems,
            item.at("from")
                .require(sources.insert(from_faq), "duplicate page source"),
        );
        push(
            problems,
            item.at("from")
                .require(!from_faq || faq.is_some(), "FAQ page view requires a FAQ view"),
        );
        push(
            problems,
            item.at("line").require(
                !tree || field_value(row, "line").is_some(),
                "tree view requires a line template",
            ),
        );
        push(
            problems,
            item.at("text").require(
                !tree || field_value(row, "text").is_none(),
                "text and tree views are mutually exclusive",
            ),
        );
    }

    for (key, group) in [
        ("nqp.party.accept_zones", "quests_party_ui"),
        ("nqp.party.locked_zones", "quests_party_ui"),
        ("nqp.board.off_zones", "quests_party_ui"),
    ] {
        let values = profile.list(key).unwrap_or_default();
        let mut seen = BTreeSet::new();
        let file = value_file(group);
        for (index, value) in values.iter().enumerate() {
            if let V::Int(number) = value {
                push(
                    problems,
                    Check::root(&file)
                        .at(key)
                        .at(index)
                        .require(seen.insert(number), "duplicate zone"),
                );
            }
        }
    }
    for (key, group, field) in [
        ("hlp.world_map.note_kinds", "helper_ui", "kind"),
        ("wkc.election.pages", "wkc", "page"),
        ("wkc.map_vote.pages", "wkc", "page"),
        ("wkc.siege.towns", "wkc", "town"),
    ] {
        let mut seen = BTreeSet::new();
        let file = value_file(group);
        for (index, row) in profile.list(key).unwrap_or_default().iter().enumerate() {
            if let Some(V::Int(id)) = field_value(row, field) {
                push(
                    problems,
                    Check::root(&file)
                        .at(key)
                        .at(index)
                        .at(field)
                        .require(seen.insert(id), "duplicate ID"),
                );
            }
        }
    }

    let mut views = BTreeSet::new();
    let require_view = profile
        .manifest()
        .is_some_and(|manifest| manifest.profile_api >= crate::ApiVersion { major: 1, minor: 13 });
    for (index, row) in profile
        .list("wkc.map_vote.pages")
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let field = Check::root("profile/wkc.toml")
            .at("wkc.map_vote.pages")
            .at(index)
            .at("view");
        if let Some(V::Str(view)) = field_value(row, "view") {
            push(problems, field.require(views.insert(view), "duplicate view"));
        } else {
            push(
                problems,
                field.require(!require_view, "map-vote page requires a view"),
            );
        }
    }

    let rows = profile.int("sale_board.page_rows");
    if let (Some(rows), Some(override_rows)) = (rows, profile.int("blc.board.rows")) {
        push(
            problems,
            Check::root("profile/ui/boards.toml")
                .at("blc.board.rows")
                .require(rows == override_rows, "must match sale_board.page_rows"),
        );
    }
    for (key, group, rows, last) in [
        (
            "nqp.board.columns",
            "quests_party_ui",
            profile.int("nqp.board.rows"),
            99,
        ),
        (
            "blc.board.columns",
            "boards_ui",
            profile.int("blc.board.rows").or(rows),
            i64::from(u16::MAX),
        ),
    ] {
        if let (Some(rows), Some(columns)) = (rows, profile.list(key)) {
            push(
                problems,
                check_columns(&value_file(group), key, columns, rows, last),
            );
        }
    }

    for (key, file) in [
        ("blc.board.group", "profile/ui/boards.toml"),
        ("wkc.number.group", "profile/wkc.toml"),
    ] {
        if let Some(V::Str(separator)) = profile.get(key) {
            push(
                problems,
                Check::root(file).at(key).require(
                    separator.chars().count() <= 1,
                    "expected at most one Unicode scalar",
                ),
            );
        }
    }
    check_board_codes(profile, problems);
    check_war_codes(profile, problems);
    if let Some(V::Record(keys)) = profile.get("wkc.arena.keys") {
        for (key, value) in keys {
            if let V::Str(letter) = value {
                push(
                    problems,
                    Check::root("profile/wkc.toml")
                        .at("wkc.arena.keys")
                        .at(key)
                        .require(
                            letter.chars().count() == 1 && letter.chars().all(char::is_alphabetic),
                            "expected one letter",
                        ),
                );
            }
        }
    }
    if let Some(V::Record(choices)) = profile.get("wkc.ruler_choice") {
        let mut purposes = 0;
        let at = Check::root("profile/wkc.toml").at("wkc.ruler_choice");
        for (key, value) in choices {
            let label = matches!(key.as_str(), "ok" | "in_favour" | "against_label");
            if !label {
                purposes += 1;
            }
            push(
                problems,
                at.at(key).require(
                    if label {
                        matches!(value, V::Str(_))
                    } else {
                        matches!(value, V::Record(_))
                    },
                    "expected a label string or a purpose record according to the key",
                ),
            );
        }
        push(problems, at.require(purposes <= 16, "at most 16 purposes"));
    }
}

fn check_columns(file: &str, key: &str, columns: &[V], rows: i64, last: i64) -> Checked {
    let mut kinds = BTreeSet::new();
    let mut ranges = Vec::<std::ops::Range<i64>>::new();
    for (index, column) in columns.iter().enumerate() {
        let at = Check::root(file).at(key).at(index);
        if let Some(V::Str(kind)) = field_value(column, "content") {
            at.at("content")
                .require(kinds.insert(kind), "duplicate content")?;
        }
        if let Some(V::Int(first)) = field_value(column, "first") {
            let end = first + rows;
            at.at("first")
                .require(end - 1 <= last, "last row is out of range")?;
            at.at("first").require(
                ranges
                    .iter()
                    .all(|previous| end <= previous.start || *first >= previous.end),
                "column ranges overlap",
            )?;
            ranges.push(*first..end);
        }
    }
    Ok(())
}

fn check_board_codes(profile: &Profile, problems: &mut Vec<Problem>) {
    let Some(V::Record(requests)) = profile.get("blc.board.codes") else {
        return;
    };
    for (request, codes) in requests {
        if let V::Record(codes) = codes {
            for (code, binding) in codes {
                let at = Check::root("profile/ui/boards.toml")
                    .at("blc.board.codes")
                    .at(request)
                    .at(code);
                let hidden = matches!(field_value(binding, "display"), Some(V::Str(mode)) if mode == "none");
                push(
                    problems,
                    at.at("text").require(
                        hidden || field_value(binding, "text").is_some(),
                        "required when the result is displayed",
                    ),
                );
            }
        }
    }
}

fn field_value<'a>(record: &'a V, field: &str) -> Option<&'a V> {
    match record {
        V::Record(fields) => fields.get(field),
        _ => None,
    }
}

fn push(problems: &mut Vec<Problem>, result: Checked) {
    if let Err(problem) = result {
        problems.push(*problem);
    }
}

fn check_war_codes(profile: &Profile, problems: &mut Vec<Problem>) {
    let Some(V::Record(messages)) = profile.get("wkc.codes") else {
        return;
    };
    for (message, entry) in messages {
        let at = Check::root("profile/wkc.toml").at("wkc.codes").at(message);
        let ops: &[&str] = match message.as_str() {
            "ArenaResult" => &["create", "join", "spectate", "leave", "list"],
            "LobbyResult" => &[
                "enter",
                "leave",
                "ready",
                "not_ready",
                "group_ready",
                "stadium_up",
                "stadium_down",
                "rule_up",
                "rule_down",
                "stake_up",
                "stake_down",
                "start",
            ],
            "Question" => &["status"],
            "ElectionReply" => &[
                "schedule",
                "nominate",
                "turn_down",
                "nominees",
                "vote",
                "plans",
                "plan",
                "post_plan",
            ],
            "ImpeachReply" => &[
                "propose",
                "senate_vote",
                "public_vote",
                "status",
                "supporters",
                "prompt",
            ],
            "RulerCommandResult" => &["coin_event", "exp_event", "prize", "weather", "royal_order"],
            "TreasuryReply" => &[
                "check",
                "collect",
                "rate",
                "set_rate",
                "ruler_item",
                "introduction",
                "write_introduction",
            ],
            "MapVoteReply" => &["open", "time", "maps", "vote"],
            "SiegeReply" => &[
                "apply",
                "cancel",
                "schedule",
                "assault",
                "challengers",
                "defenders",
                "collect",
                "tariff",
                "set_rate",
                "set_fee",
            ],
            "EventJoinResult" | "DuelState" | "LobbyBets" | "ReportResult" | "ReportList"
            | "ReportVoteResult" | "CloakResult" => &[],
            _ => {
                problems.push(*at.error("unknown WKC reply message"));
                continue;
            }
        };
        if ops.is_empty() {
            check_war_code_bindings(&at, entry, problems);
        } else if let V::Record(operations) = entry {
            for (op, bindings) in operations {
                let at = at.at(op);
                if ops.contains(&op.as_str()) {
                    check_war_code_bindings(&at, bindings, problems);
                } else {
                    problems.push(*at.error("unknown reply operation"));
                }
            }
        }
    }
}

fn check_war_code_bindings(at: &Check<'_>, entry: &V, problems: &mut Vec<Problem>) {
    let V::Record(codes) = entry else { return };
    for (code, binding) in codes {
        let at = at.at(code);
        let hidden = matches!(field_value(binding, "show"), Some(V::Str(mode)) if mode == "none");
        push(
            problems,
            at.at("text").require(
                hidden || field_value(binding, "text").is_some(),
                "required when the result is displayed",
            ),
        );
    }
}

/// NQP-044A (Q-2409): the viewer's sections name a heading and groups by control paths, the requirements' heading
/// (where the stack starts) not empty, and no group twice.
fn check_viewer_sections(profile: &Profile, problems: &mut Vec<Problem>, at: &Check<'_>) {
    let Some(sections) = crate::engine::ui_bindings::foundation::viewer_sections(profile) else {
        return;
    };
    let at = at.at("nqp.viewer.sections");
    let valid = |path: &str| crate::engine::front::valid_control_path(path) && path.split('/').count() <= 16;
    let mut groups = BTreeSet::new();
    for (name, section) in [("needs", &sections.needs), ("rewards", &sections.rewards)] {
        let at = at.at(name);
        push(
            problems,
            at.at("heading").require(
                valid(&section.heading) && (name != "needs" || !section.heading.is_empty()),
                "invalid control path",
            ),
        );
        for (index, group) in section.groups.iter().enumerate() {
            push(
                problems,
                at.at("groups").at(index).require(
                    valid(group) && !group.is_empty() && groups.insert(group.as_str()),
                    "invalid or repeated control path",
                ),
            );
        }
    }
}

/// NQP-028 and NQP-029 (Q-2070): template rows belong to the menu window and the pager to the talk window.
fn check_window_tables(profile: &Profile, problems: &mut Vec<Problem>, at: &Check<'_>) {
    let Some(V::Record(windows)) = profile.get("nqp.windows") else {
        return;
    };
    let at = at.at("nqp.windows");
    for (window, binding) in windows {
        for (key, owner) in [("rows", "npc_dialogue_menu"), ("pager", "npc_dialogue")] {
            let set = field_value(binding, key).is_some_and(|value| *value != V::Unset);
            push(
                problems,
                at.at(window)
                    .at(key)
                    .require(!set || window == owner, &format!("only `{owner}` takes `{key}`")),
            );
        }
    }
}

fn check_nation_ids(profile: &Profile, complete: bool, problems: &mut Vec<Problem>, at: &Check<'_>) {
    let Some(V::Record(windows)) = profile.get("nqp.windows") else {
        return;
    };
    let nations = profile.front_data().creation.nation_ids();
    let at = at.at("nqp.windows");
    for (window, binding) in windows {
        let Some(V::Record(ids)) = field_value(binding, "ids") else {
            continue;
        };
        for (canonical, remap) in ids {
            let V::Record(by_nation) = remap else { continue };
            for (nation, path) in by_nation {
                let entry = at.at(window).at("ids").at(canonical).at(nation);
                push(
                    problems,
                    entry.require(
                        !complete || nation.parse::<u32>().is_ok_and(|id| nations.contains(&id)),
                        "unknown nation ID",
                    ),
                );
                if let V::Str(path) = path {
                    push(
                        problems,
                        entry.require(
                            crate::engine::front::valid_control_path(path) && path.split('/').count() <= 16,
                            "invalid control path",
                        ),
                    );
                }
            }
        }
    }
}
