//! Localized slash command matching and GM template expansion.

use cs_formats::strings::player::fold_case;
use cs_profile::engine::hud::{self, Action, ActionArgument, Command, HudSettings};

use super::super::{Player, Text};

#[derive(Debug)]
pub(crate) struct Invocation {
    pub action: Action,
    pub argument: Option<ActionArgument>,
    pub words: Vec<String>,
    pub rest: String,
}

pub(in crate::hud) fn parse(
    rows: &[Command],
    settings: &HudSettings,
    text: Text<'_>,
    line: &str,
    player: Player,
) -> Option<Invocation> {
    let unprefixed = line.strip_prefix(hud::chat_command_prefix(text.profile))?;
    let line = unprefixed.trim_start_matches(' ');
    let words: Vec<_> = line
        .split(' ')
        .filter(|word| !word.is_empty())
        .take(settings.cmd_max_words.into())
        .collect();
    words.first()?;
    let folded: Vec<_> = words.iter().map(|word| fold_case(word)).collect();
    let mut best = None;
    let mut width = 0;
    for row in rows.iter().filter(|row| row.gm_level <= player.gm_level) {
        let phrase = text.format(&row.word, &[]);
        let phrase = fold_case(&phrase);
        let required: Vec<_> = phrase.split(' ').filter(|word| !word.is_empty()).collect();
        if required.len() > width
            && (settings.cmd_multi_word || required.len() == 1)
            && required.len() <= words.len()
            && folded
                .iter()
                .zip(&required)
                .all(|(word, required)| word == required)
        {
            width = required.len();
            best = Some(row);
        }
    }
    let (action, argument) = match best {
        Some(row) if row.standing_only && (player.sitting || !player.still) => return None,
        Some(row) if row.action == Action::Ruler => {
            (row.action, Some(ActionArgument::Text(row.word.clone())))
        }
        Some(row) if row.action != Action::Gm => (row.action, row.arg.clone()),
        Some(_) => (Action::Gm, Some(ActionArgument::Text(unprefixed.into()))),
        None if player.gm_level > 0 => (Action::Gm, Some(ActionArgument::Text(unprefixed.into()))),
        None => return None,
    };
    let rest = (0..width)
        .try_fold(line, |tail, _| {
            tail.trim_start_matches(' ').split_once(' ').map(|(_, rest)| rest)
        })
        .unwrap_or_default()
        .trim_start_matches(' ')
        .to_owned();
    Some(Invocation {
        action,
        argument,
        words: words.into_iter().skip(width).map(str::to_owned).collect(),
        rest,
    })
}

pub(super) fn expand(
    template: &str,
    invocation: &Invocation,
    zone: u16,
    target: Option<&str>,
) -> Option<String> {
    let word = |index| invocation.words.get(index).map(String::as_str);
    let mut result = String::new();
    let mut tail = template;
    while let Some((literal, slot)) = tail.split_once('{') {
        result.push_str(literal);
        let (name, remaining) = slot.split_once('}')?;
        match name {
            "1" => result.push_str(word(0)?),
            "2" => result.push_str(word(1)?),
            "3" => result.push_str(word(2)?),
            "rest" if !invocation.rest.is_empty() => result.push_str(&invocation.rest),
            "zone" => result.push_str(&zone.to_string()),
            // Displayed coordinates as typed: every server command taking coordinates reads displayed ones
            // (INP gm_template, GM-002; Q-1533).
            "x" => result.push_str(word(0)?),
            "z" => result.push_str(word(1)?),
            "target" => result.push_str(target?),
            _ => return None,
        }
        tail = remaining;
    }
    result.push_str(tail);
    Some(result)
}
