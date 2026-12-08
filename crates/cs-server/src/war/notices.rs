//! WAR-110 announcement messages and WAR-112 entry notices.

mod format;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use cs_proto::{Notice, NoticeLines, ServerMessage, StripItem, StripItems, StripOp, Text};

use crate::config::ContentConfig;
use crate::content::{ContentError, ContentProblem, locate_release, record_problem};

pub(super) fn announcement(war: &str, text: &str, kind: &str, args: &[String]) -> Option<Notice> {
    let args: Vec<_> = std::iter::once(crate::notice_args::string_id_arg(war))
        .chain(args.iter().cloned())
        .collect();
    // Q: Args (specs/32) cannot carry longer names or commander lists. Refuse the whole notice.
    if args.len() > 8 || args.iter().any(|arg| arg.len() > 64) {
        tracing::warn!(war, text, "war notice arguments exceed the wire bounds");
        return None;
    }
    Some(Notice {
        kind: kind.to_owned(),
        text: Some(text.to_owned()),
        args,
        literal: None,
        from: None,
    })
}

#[derive(Default)]
pub(super) struct Notices {
    lines_path: Option<PathBuf>,
    strip_path: Option<PathBuf>,
    style: u8,
    current: RwLock<Arc<EntryNotices>>,
    reload: Mutex<()>,
}

#[derive(Default)]
struct EntryNotices {
    lines: Vec<String>,
    items: Vec<StripItem>,
}

impl Notices {
    pub(super) fn load(profile: &cs_profile::Profile, config: &ContentConfig) -> Result<Self, ContentError> {
        let notices = Self::configured(profile, config)?;
        notices.reload()?;
        Ok(notices)
    }

    pub(super) fn validate_content(
        profile: &cs_profile::Profile,
        config: &ContentConfig,
        problems: &mut Vec<ContentProblem>,
    ) {
        if let Some(notices) = record_problem(Self::configured(profile, config), problems) {
            record_problem(read(notices.lines_path.as_deref(), format::lines), problems);
            record_problem(read(notices.strip_path.as_deref(), format::strip), problems);
        }
    }

    fn configured(profile: &cs_profile::Profile, config: &ContentConfig) -> Result<Self, ContentError> {
        let lines_path = profile.str("war.notices_file").map(Path::new);
        let strip_path = profile.str("war.strip_file").map(Path::new);
        if lines_path.is_none() && strip_path.is_none() {
            return Ok(Self::default());
        }
        let root = match &config.release_dir {
            Some(root) => root.clone(),
            None => locate_release(&config.path, &config.channel)?.1,
        };
        let style = profile
            .list("wkc.strip.styles")
            .unwrap_or_default()
            .iter()
            .position(|value| matches!(value, cs_profile::ProfileValue::Str(name) if name == "notice"))
            .unwrap_or_default() as u8;
        Ok(Self {
            lines_path: lines_path.map(|path| root.join(path)),
            strip_path: strip_path.map(|path| root.join(path)),
            style,
            ..Self::default()
        })
    }

    pub(super) fn reload(&self) -> Result<(), ContentError> {
        // Serialize the reads as well as the swap. Entrants only take the snapshot lock.
        let _reload = self.reload.lock().unwrap_or_else(PoisonError::into_inner);
        let lines = read(self.lines_path.as_deref(), format::lines)?;
        let items = read(self.strip_path.as_deref(), format::strip)?
            .into_iter()
            .enumerate()
            .map(|(index, item)| StripItem {
                key: format!("notice.{}", index + 1),
                style: self.style,
                order: index as u8,
                label: Text::Literal(item.title),
                text: Text::Literal(item.text),
                minutes: None,
            })
            .collect();
        *self.current.write().unwrap_or_else(PoisonError::into_inner) =
            Arc::new(EntryNotices { lines, items });
        Ok(())
    }

    pub(super) fn send(&self, send: &impl Fn(ServerMessage) -> bool) -> bool {
        let entry = self
            .current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        (entry.lines.is_empty()
            || send(ServerMessage::NoticeLines(NoticeLines {
                lines: entry.lines.clone(),
            })))
            && (entry.items.is_empty()
                || send(ServerMessage::StripItems(StripItems {
                    op: StripOp::Set,
                    items: entry.items.clone(),
                    keys: Vec::new(),
                })))
    }
}

fn read<T: Default>(
    path: Option<&Path>,
    parse: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, ContentError> {
    let Some(path) = path else { return Ok(T::default()) };
    let source = std::fs::read_to_string(path).map_err(|source| ContentError::Io {
        path: path.to_owned(),
        source,
    })?;
    parse(&source).map_err(|error| ContentError::Profile(format!("{}: {error}", path.display())))
}

#[cfg(test)]
mod announcement_tests {
    #[test]
    fn war_110_refuses_oversized_arguments_without_truncation() {
        let max = "é".repeat(32);
        let arguments = [max.clone()];
        let notice = super::announcement("War", "war.notice", "war", &arguments).unwrap();
        assert_eq!(notice.args, ["@War", max.as_str()]);
        assert!(super::announcement("War", "war.notice", "war", &[format!("{max}x")]).is_none());
        assert!(super::announcement(&max, "war.notice", "war", &[]).is_none());
        assert!(super::announcement(&"x".repeat(63), "war.notice", "war", &[]).is_some());
        assert!(super::announcement("War", "war.notice", "war", &vec![String::new(); 8]).is_none());
    }
}
