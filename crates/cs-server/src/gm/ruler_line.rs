//! Syntax and authorization shared by the ruler GM commands and the fuzzer.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RulerAction<'a> {
    Set(&'a str),
    Clear,
    StartElection,
    EndElection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RulerAdmin<'a> {
    pub nation: u8,
    pub action: RulerAction<'a>,
}

pub(crate) fn parse(line: &str, level: u8) -> Option<Result<RulerAdmin<'_>, &'static str>> {
    let mut args = line.trim().trim_start_matches('/').split_whitespace();
    let command = args.next()?;
    let ruler = command.eq_ignore_ascii_case("ruler");
    if !ruler && !command.eq_ignore_ascii_case("election") {
        return None;
    }
    if level < 3 {
        return None;
    }
    Some((|| {
        let op = args.next().ok_or("invalid")?;
        let nation = args
            .next()
            .and_then(|word| word.parse().ok())
            .filter(|&nation| nation != 0)
            .ok_or("invalid")?;
        let name = args.next();
        if args.next().is_some() {
            return Err("invalid");
        }
        let action = match (ruler, op.to_ascii_lowercase().as_str(), name) {
            (true, "set", Some(name)) => RulerAction::Set(name),
            (true, "clear", None) => RulerAction::Clear,
            (false, "start", None) => RulerAction::StartElection,
            (false, "end", None) => RulerAction::EndElection,
            _ => return Err("invalid"),
        };
        Ok(RulerAdmin { nation, action })
    })())
}
