//! Clan war and battle checks and prompts (CSC-055 and CSC-056).

use cs_profile::Profile;

use crate::session::social::{ClanWarKind, ClanWarPhase, ClanWarResult};

use super::clan::{records, string_field, uint_field};

// These flows use the existing UIS-051 message boxes and HUD text.
pub(crate) const CHALLENGE: &str = "clans.war.challenge";
pub(crate) const WAITING: &str = "clans.war.waiting";

pub(crate) struct StateRow<'a> {
    pub text: &'a str,
    pub show: &'a str,
    pub channel: Option<&'a str>,
    pub colour: u32,
}

pub(crate) fn kind_key(kind: ClanWarKind) -> &'static str {
    match kind {
        ClanWarKind::War => "war",
        ClanWarKind::Battle => "battle",
    }
}

pub(crate) fn colour(profile: &Profile) -> u32 {
    super::clan::number(profile, "clans.war.colour", 0xffffff00) as u32
}

/// CSC-056 (Q-2505): whether the player who refused or withdrew reads the state's row too.
pub(crate) fn own_answer_text(profile: &Profile) -> bool {
    profile.bool("clans.war.own_answer_text").unwrap_or(true)
}

pub(crate) fn state_row(
    profile: &Profile,
    kind: ClanWarKind,
    state: ClanWarPhase,
    result: Option<ClanWarResult>,
) -> Option<StateRow<'_>> {
    let state = match state {
        ClanWarPhase::Pending => "pending",
        ClanWarPhase::Begun => "begun",
        ClanWarPhase::Ended => "ended",
        ClanWarPhase::Withdrawn => "withdrawn",
        ClanWarPhase::Declined => "declined",
        ClanWarPhase::Record => "record",
    };
    let result = result.map(|result| match result {
        ClanWarResult::Won => "won",
        ClanWarResult::Lost => "lost",
        ClanWarResult::Draw => "draw",
    });
    let row = records(profile, "clans.war.states").find(|row| {
        string_field(Some(row), "kind") == Some(kind_key(kind))
            && string_field(Some(row), "state") == Some(state)
            && string_field(Some(row), "result").is_none_or(|expected| result == Some(expected))
    });
    Some(StateRow {
        text: string_field(row, "text")?,
        show: string_field(row, "show").unwrap_or("line"),
        channel: string_field(row, "channel"),
        colour: uint_field(row, "colour").unwrap_or_else(|| colour(profile)),
    })
}

#[cfg(test)]
mod tests {
    use cs_profile::{MANIFEST_ID, MemorySource, engine};

    use super::*;

    #[test]
    fn state_rows_use_first_matching_kind_phase_and_result() {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='war-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social']",
            )
            .with(
                "profile/social.toml",
                r#"
[clans.war]
colour = 0xffcbba90
states = [
    {kind='war',state='pending',text='fixture.pending'},
    {kind='war',state='ended',result='won',text='fixture.victory',show='box'},
    {kind='war',state='ended',text='fixture.other',channel='clan',colour=0xff102030},
    {kind='war',state='ended',result='lost',text='fixture.shadowed',show='box'},
    {kind='battle',state='ended',result='won',text='fixture.battle',show='none'},
]
"#,
            );
        let profile = Profile::load(
            &source,
            &engine::profile_schema().expect("engine schema"),
            &engine::engine_tables().expect("engine tables"),
        )
        .expect("synthetic war profile");
        use ClanWarKind::{Battle, War};
        use ClanWarPhase::{Begun, Ended, Pending};
        use ClanWarResult::{Lost, Won};

        for (kind, phase, result, text, show, channel, colour) in [
            (War, Pending, None, "fixture.pending", "line", None, 0xffcbba90),
            (War, Ended, Some(Won), "fixture.victory", "box", None, 0xffcbba90),
            (
                War,
                Ended,
                Some(Lost),
                "fixture.other",
                "line",
                Some("clan"),
                0xff102030,
            ),
            (
                Battle,
                Ended,
                Some(Won),
                "fixture.battle",
                "none",
                None,
                0xffcbba90,
            ),
        ] {
            let row = state_row(&profile, kind, phase, result).expect("matching state row");
            assert_eq!(
                (row.text, row.show, row.channel, row.colour),
                (text, show, channel, colour)
            );
        }
        assert!(state_row(&profile, Battle, Begun, None).is_none());
        assert!(state_row(&profile, Battle, Ended, None).is_none());
    }
}
