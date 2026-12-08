//! WAR-115 command syntax and minimum levels.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command<'a> {
    List,
    Open(u16, Option<u32>),
    Close(u16),
    End(u16),
    Waves(u16),
    Winner(u16, u8),
    Commanders(u16),
    Counts(u16),
    Objective(u16, u8, u8),
    Points(&'a str, i32),
    Title(&'a str, u16),
}

pub(crate) fn parse(line: &str, level: u8) -> Option<Result<Command<'_>, &'static str>> {
    let mut args = line.trim().trim_start_matches('/').split_whitespace();
    let command = args.next()?.to_ascii_lowercase();
    let op = if command == "war" {
        args.next()?.to_ascii_lowercase()
    } else {
        command.clone()
    };
    let minimum = match (command.as_str(), op.as_str()) {
        ("war", "list") => 1,
        ("war", "waves" | "counts") => 2,
        ("war", "open" | "close" | "end" | "winner" | "commanders" | "objective")
        | ("points", _)
        | ("title", _) => 3,
        _ => return None,
    };
    if level < minimum {
        return None;
    }

    let parsed = (|| {
        use Command as C;
        let command = match op.as_str() {
            "list" => C::List,
            "open" => C::Open(
                number(args.next())?,
                args.next().map(|arg| number(Some(arg))).transpose()?,
            ),
            "close" => C::Close(number(args.next())?),
            "end" => C::End(number(args.next())?),
            "waves" => C::Waves(number(args.next())?),
            "winner" => C::Winner(number(args.next())?, number(args.next())?),
            "commanders" => C::Commanders(number(args.next())?),
            "counts" => C::Counts(number(args.next())?),
            "objective" => C::Objective(number(args.next())?, number(args.next())?, number(args.next())?),
            "points" => C::Points(args.next().ok_or("invalid")?, number(args.next())?),
            "title" => C::Title(args.next().ok_or("invalid")?, number(args.next())?),
            _ => return Err("invalid"),
        };
        if args.next().is_some() {
            return Err("invalid");
        }
        Ok(command)
    })();
    Some(parsed)
}

fn number<T: std::str::FromStr>(arg: Option<&str>) -> Result<T, &'static str> {
    arg.and_then(|arg| arg.parse().ok()).ok_or("invalid")
}
