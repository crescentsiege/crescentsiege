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
    /// The command word as typed (the matched words, for a command of more than one).
    pub command: String,
    /// The line as typed after the command prefix, as a plain GM command sends it.
    pub typed: String,
    pub gm_level: u8,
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
    let command = words.iter().take(width).copied().collect::<Vec<_>>().join(" ");
    Some(Invocation {
        action,
        argument,
        command,
        typed: unprefixed.to_owned(),
        gm_level: player.gm_level,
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
    // A fixed template (no placeholder, `invisible on`) keeps only its command word when the player typed an
    // argument: the explicit argument replaces the template's own, so `/invisible off` sends `invisible off`.
    if !invocation.rest.is_empty()
        && !template.contains('{')
        && let Some(command) = template.split(' ').find(|word| !word.is_empty())
    {
        return Some(format!("{command} {}", invocation.rest));
    }
    // A template that starts with the typed command word stands for the server's own command, which takes other
    // forms too: a GM's line with fewer or more words than the template takes (one without `{rest}`) is sent as
    // typed, so `/goto <name>` reaches the server beside a `goto {x} {z}` row (Q-2579).
    if invocation.gm_level >= 1
        && template.contains('{')
        && !template.contains("{rest}")
        && template
            .split(' ')
            .find(|word| !word.is_empty())
            .is_some_and(|first| fold_case(first) == fold_case(&invocation.command))
        && invocation.rest.split(' ').filter(|word| !word.is_empty()).count() != words_taken(template)
    {
        return Some(invocation.typed.clone());
    }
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

/// How many typed words after the command a template takes: the highest word its placeholders name.
fn words_taken(template: &str) -> usize {
    template
        .split('{')
        .skip(1)
        .filter_map(|slot| slot.split_once('}'))
        .map(|(name, _)| match name {
            "1" | "x" => 1,
            "2" | "z" => 2,
            "3" => 3,
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(rest: &str) -> Invocation {
        Invocation {
            action: Action::GmTemplate,
            argument: None,
            words: rest
                .split(' ')
                .filter(|word| !word.is_empty())
                .map(str::to_owned)
                .collect(),
            rest: rest.to_owned(),
            command: String::new(),
            typed: rest.to_owned(),
            gm_level: 0,
        }
    }

    /// `/<command> <rest>` typed by a player of `gm_level`.
    fn typed_as(command: &str, rest: &str, gm_level: u8) -> Invocation {
        Invocation {
            command: command.to_owned(),
            typed: format!("{command} {rest}").trim_end().to_owned(),
            gm_level,
            ..typed(rest)
        }
    }

    #[test]
    fn inp_123_fixed_gm_template_passes_an_explicit_argument_through() {
        // The typed argument replaces a fixed template's own: `/invisible off` is not sent as `invisible on`.
        assert_eq!(
            expand("invisible on", &typed("off"), 1, None).as_deref(),
            Some("invisible off")
        );
        // Without one the fixed template is sent as written.
        assert_eq!(
            expand("invisible on", &typed(""), 1, None).as_deref(),
            Some("invisible on")
        );
        // A template with placeholders still takes only the words it names.
        assert_eq!(
            expand("time {1}", &typed("12 30"), 1, None).as_deref(),
            Some("time 12")
        );
        assert_eq!(
            expand("goto {zone} {x} {z}", &typed("4 5"), 7, None).as_deref(),
            Some("goto 7 4 5")
        );
    }

    #[test]
    fn inp_123_gm_template_sends_a_gm_line_with_other_word_counts_as_typed() {
        // Q-2579: the `goto {x} {z}` row bound to `goto` also carries the server's `goto <name>` and
        // `goto <zone> <x> <z>`.
        let goto = |rest, level| expand("goto {x} {z}", &typed_as("goto", rest, level), 7, None);
        assert_eq!(goto("10 20", 1).as_deref(), Some("goto 10 20"));
        assert_eq!(goto("Wanderer", 1).as_deref(), Some("goto Wanderer"));
        assert_eq!(goto("10 481 1194", 1).as_deref(), Some("goto 10 481 1194"));
        assert_eq!(goto("", 1).as_deref(), Some("goto"));
        assert_eq!(goto("-4 9", 2).as_deref(), Some("goto -4 9"));
        // The command word matches whatever its case; the line keeps the case typed.
        assert_eq!(
            expand("goto {x} {z}", &typed_as("GoTo", "Wanderer", 1), 7, None).as_deref(),
            Some("GoTo Wanderer")
        );
        // Placeholders that take no typed word count as none.
        assert_eq!(
            expand("goto {zone}", &typed_as("goto", "Wanderer", 1), 7, None).as_deref(),
            Some("goto Wanderer")
        );
        assert_eq!(
            expand("goto {zone}", &typed_as("goto", "", 1), 7, None).as_deref(),
            Some("goto 7")
        );
        assert_eq!(
            expand("goto {zone} {x} {z}", &typed_as("goto", "4 5", 1), 7, None).as_deref(),
            Some("goto 7 4 5")
        );
    }

    #[test]
    fn inp_123_gm_template_without_gm_level_keeps_missing_words_doing_nothing() {
        let goto = |rest| expand("goto {x} {z}", &typed_as("goto", rest, 0), 7, None);
        assert_eq!(goto("10 20").as_deref(), Some("goto 10 20"));
        assert_eq!(goto("Wanderer"), None);
        assert_eq!(goto("10 481 1194").as_deref(), Some("goto 10 481"));
    }

    #[test]
    fn inp_123_gm_template_under_another_word_keeps_missing_words_doing_nothing() {
        // The template's first word differs from the command word: only the placeholder rules apply.
        let tele = |rest| expand("goto {x} {z}", &typed_as("tele", rest, 1), 7, None);
        assert_eq!(tele("10 20").as_deref(), Some("goto 10 20"));
        assert_eq!(tele("Wanderer"), None);
        assert_eq!(tele("10 481 1194").as_deref(), Some("goto 10 481"));
        // So does a template whose first word is a placeholder.
        assert_eq!(expand("{1} {2}", &typed_as("goto", "Wanderer", 1), 7, None), None);
    }

    #[test]
    fn inp_123_gm_template_with_rest_is_expanded_for_a_gm() {
        let goto = |rest| expand("goto {zone} {rest}", &typed_as("goto", rest, 1), 7, None);
        assert_eq!(goto("Wanderer").as_deref(), Some("goto 7 Wanderer"));
        assert_eq!(goto("10 481 1194").as_deref(), Some("goto 7 10 481 1194"));
        assert_eq!(goto(""), None);
    }

    #[test]
    fn inp_123_fixed_gm_template_keeps_its_own_rule_for_a_gm() {
        // Q-1759 still governs a template with no placeholder: its first word, then the typed rest.
        assert_eq!(
            expand("invisible on", &typed_as("Invisible", "off", 1), 1, None).as_deref(),
            Some("invisible off")
        );
        assert_eq!(
            expand("invisible on", &typed_as("invisible", "", 1), 1, None).as_deref(),
            Some("invisible on")
        );
    }
}
