//! Q-1721 (specs/32 `Args`): the argument names that each string key the server sends with `Args`
//! declares, in declared order. The client gives the i-th `Args` value the i-th declared name, so
//! the server must send the values in exactly this order. Tests name each value they expect and
//! [`args`] places it by these lists, so a send that reorders its values, or a declaration that
//! changes, fails the test.
//!
//! The lists are the spec rows' declarations (OPS-030A, GM-011, IXS-020, WAR-050 to WAR-052,
//! WAR-102, WAR-110, NQS-085): no engine crate declares these keys' arguments yet. WAR-110's
//! "every one also gets `{war}`" is the first argument of every war notice.

#![allow(clippy::panic)]

/// OPS-030A, GM-011: `report.new` (`{ name, reporter }`).
pub(crate) const REPORT_NEW: &[&str] = &["name", "reporter"];

/// NQS-085: `board.advert` (`[name, message]`).
pub(crate) const BOARD_ADVERT: &[&str] = &["name", "message"];

/// IXS-020, IXS-021: a showcase's announcement (`{name}`, then `{item}`), whatever key the
/// event or rule names.
pub(crate) const SHOWCASE: &[&str] = &["name", "item"];

/// WAR-050 to WAR-052: a `war_objectives.notice` (`{clan}`, `{name}`, `{nation}`, `{objective}`).
pub(crate) const OBJECTIVE_NOTICE: &[&str] = &["war", "clan", "name", "nation", "objective"];

/// WAR-110: the arguments of the announcement `announcement`. `capture` ends with WAR-102's
/// `{clan}`, which only a siege's capture sends.
pub(crate) fn war(announcement: &str) -> &'static [&'static str] {
    match announcement {
        "opened" | "no_winner" | "closing" | "banish" | "waves" | "cleared" => &["war"],
        "victory" => &["war", "winner", "killed", "lost"],
        "won" | "lost" => &["war", "nation", "other", "killed", "lost"],
        "commanders" => &["war", "nation", "list"],
        "commander_killed" => &["war", "nation", "clan", "name"],
        "capture" => &["war", "nation", "objective", "count", "clan"],
        "objective_own" | "objective_other" => &["war", "objective"],
        "prize" => &["war", "nation", "name", "amount"],
        "ruler_elected" => &["war", "nation", "name"],
        "royal_order" => &["war", "nation"],
        "stage" => &["war", "stage"],
        "upcoming" => &["war", "minutes", "start", "min_level", "max_level"],
        other => panic!("WAR-110 declares no announcement {other}"),
    }
}

/// The `Args` that carry `named` for a key declaring `declared`: each value at its name's place,
/// whatever order `named` lists them in. A message may stop before the last declared names
/// (they show as missing, STR-013) but never leave a gap or send a name the key doesn't declare.
pub(crate) fn args(declared: &[&str], named: &[(&str, &str)]) -> Vec<String> {
    for (name, _) in named {
        assert!(declared.contains(name), "{name} is not declared by {declared:?}");
    }
    let values: Vec<String> = declared
        .iter()
        .map_while(|name| {
            named
                .iter()
                .find(|(named, _)| named == name)
                .map(|(_, value)| (*value).to_owned())
        })
        .collect();
    assert_eq!(
        values.len(),
        named.len(),
        "{named:?} leaves a gap in {declared:?}"
    );
    values
}

#[test]
fn q_1721_args_follow_the_declared_order_not_the_named_order() {
    assert_eq!(
        args(REPORT_NEW, &[("reporter", "Plaintiff"), ("name", "Talker")]),
        ["Talker", "Plaintiff"]
    );
    assert_eq!(
        args(
            war("capture"),
            &[
                ("count", "1"),
                ("war", "@w"),
                ("objective", "@o"),
                ("nation", "@n")
            ]
        ),
        ["@w", "@n", "@o", "1"]
    );
    assert!(std::panic::catch_unwind(|| args(war("capture"), &[("war", "@w"), ("count", "1")])).is_err());
    assert!(std::panic::catch_unwind(|| args(SHOWCASE, &[("name", "A"), ("text", "B")])).is_err());
}
