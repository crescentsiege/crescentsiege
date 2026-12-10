//! Staging rules for an assets checkout whose package still references authoring drafts.
//!
//! A zone may name an event set that exists only under `src/events/`, and NPC combat rows may name
//! menus of an NPC menu table that exists only under `src/tables/`. For a playtest, such event
//! references get empty sets and such menu references are left out, in a private package copy.
//! Everything else is left for the packer's normal validation.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::Error;
use crate::folders::copy_tree;

/// Write a staged copy of `<checkout>/package` to `staged` when the package needs one. Returns
/// whether it did.
pub fn prepare(checkout: &Path, staged: &Path) -> Result<bool, Error> {
    let package = checkout.join("package");
    let drafts = draft_events(checkout, &package)?;
    let combat = package.join("tables/npc_combat.toml");
    let combat_without_menus = combat_without_menus(checkout, &package, &combat)?;
    if drafts.is_empty() && combat_without_menus.is_none() {
        return Ok(false);
    }
    copy_tree(&package, staged)?;
    if !drafts.is_empty() {
        let events = staged.join("events");
        if fs::symlink_metadata(&events).is_ok_and(|metadata| metadata.is_symlink()) {
            return Err(Error::msg("package/events must be a directory"));
        }
        fs::create_dir_all(&events).map_err(|error| Error::io(&events, error))?;
        for event in &drafts {
            let path = staged.join(event);
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .and_then(|mut file| std::io::Write::write_all(&mut file, b"format = 1\nevent = []\n"))
                .map_err(|error| Error::io(&path, error))?;
            eprintln!("playtest: using an empty set for unpublished {event}");
        }
    }
    if let Some(text) = combat_without_menus {
        let target = staged.join("tables/npc_combat.toml");
        fs::write(&target, text).map_err(|error| Error::io(&target, error))?;
        eprintln!("playtest: omitting references to the unpublished npc_menus table");
    }
    Ok(true)
}

/// `events/<name>.csevt` references of zone server files that the package lacks and `src/` has.
fn draft_events(checkout: &Path, package: &Path) -> Result<BTreeSet<String>, Error> {
    let mut zones = Vec::new();
    server_zones(&package.join("zones"), &mut zones)?;
    let mut drafts = BTreeSet::new();
    for zone in zones {
        let text = fs::read_to_string(&zone).map_err(|error| Error::io(&zone, error))?;
        let table: toml::Table = text
            .parse()
            .map_err(|error| Error::msg(format!("{}: {error}", zone.display())))?;
        if let Some(event) = table.get("events").and_then(toml::Value::as_str)
            && is_event_reference(event)
            && !package.join(event).exists()
            && checkout.join("src").join(event).is_file()
        {
            drafts.insert(event.to_owned());
        }
    }
    Ok(drafts)
}

fn server_zones(folder: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), Error> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry.map_err(|error| Error::io(folder, error))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|error| Error::io(&path, error))?;
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            server_zones(&path, out)?;
        } else if path.extension().is_some_and(|extension| extension == "cszsrv") {
            out.push(path);
        }
    }
    Ok(())
}

/// `events/[a-z0-9_-]+\.csevt`.
fn is_event_reference(value: &str) -> bool {
    value
        .strip_prefix("events/")
        .and_then(|name| name.strip_suffix(".csevt"))
        .is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
        })
}

/// The NPC combat table without its `menu` lines, when its rows name menus of a table that only
/// `src/` has.
fn combat_without_menus(checkout: &Path, package: &Path, combat: &Path) -> Result<Option<String>, Error> {
    let regular = |path: &Path| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file());
    let parent_is_link = combat
        .parent()
        .is_some_and(|parent| fs::symlink_metadata(parent).is_ok_and(|metadata| metadata.is_symlink()));
    let menus = package.join("tables/npc_menus");
    let menus_packaged = ["toml", "csv", "cstbl"]
        .iter()
        .any(|extension| menus.with_extension(extension).exists());
    if !regular(combat)
        || parent_is_link
        || !checkout.join("src/tables/npc_menus.toml").is_file()
        || menus_packaged
    {
        return Ok(None);
    }
    let source = fs::read_to_string(combat).map_err(|error| Error::io(combat, error))?;
    let parse = |text: &str| {
        text.parse::<toml::Table>()
            .map_err(|error| Error::msg(format!("{}: {error}", combat.display())))
    };
    let mut data = parse(&source)?;
    let Some(rows) = data.get_mut("row").and_then(toml::Value::as_array_mut) else {
        return Ok(None);
    };
    let mut any = false;
    for row in rows.iter_mut().filter_map(toml::Value::as_table_mut) {
        any |= row.remove("menu").is_some();
    }
    if !any {
        return Ok(None);
    }
    let mut stripped = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        let key = line.trim_start_matches([' ', '\t']);
        let is_menu = key
            .strip_prefix("menu")
            .is_some_and(|rest| rest.trim_start_matches([' ', '\t']).starts_with('='));
        if !is_menu {
            stripped.push_str(line);
        }
    }
    if parse(&stripped)? != data {
        return Err(Error::msg(
            "could not isolate the unpublished npc_menus references",
        ));
    }
    Ok(Some(stripped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn tst_046_stages_draft_events_and_unpublished_menu_references_only() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("assets");
        let package = checkout.join("package");
        write(
            &package.join("package.toml"),
            "name = \"demo\"\nversion = \"1.0.0\"\n",
        );
        write(
            &package.join("zones/a.cszsrv"),
            "events = \"events/draft.csevt\"\n",
        );
        write(
            &package.join("zones/b.cszsrv"),
            "events = \"events/packed.csevt\"\n",
        );
        write(&package.join("events/packed.csevt"), "format = 1\nevent = []\n");
        write(&checkout.join("src/events/draft.csevt"), "format = 1\n");
        write(
            &package.join("tables/npc_combat.toml"),
            "[[row]]\nid = 1\nmenu = 4\nhp_max = 10\n[[row]]\nid = 2\n  menu=5\n",
        );
        write(&checkout.join("src/tables/npc_menus.toml"), "[[row]]\nid = 4\n");

        let staged = dir.path().join("staged");
        assert!(prepare(&checkout, &staged).unwrap());
        assert_eq!(
            fs::read_to_string(staged.join("events/draft.csevt")).unwrap(),
            "format = 1\nevent = []\n"
        );
        assert_eq!(
            fs::read_to_string(staged.join("tables/npc_combat.toml")).unwrap(),
            "[[row]]\nid = 1\nhp_max = 10\n[[row]]\nid = 2\n"
        );
        // The checkout itself is untouched.
        assert!(!package.join("events/draft.csevt").exists());
        assert!(
            fs::read_to_string(package.join("tables/npc_combat.toml"))
                .unwrap()
                .contains("menu = 4")
        );

        // Once the menu table is packaged and the event published, nothing is staged.
        write(&package.join("tables/npc_menus.toml"), "[[row]]\nid = 4\n");
        write(&package.join("events/draft.csevt"), "format = 1\nevent = []\n");
        assert!(!prepare(&checkout, &dir.path().join("again")).unwrap());
        assert!(!dir.path().join("again").exists());
    }

    #[test]
    fn tst_046_staging_leaves_unusable_inputs_to_the_packer_and_refuses_unsafe_ones() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("assets");
        let package = checkout.join("package");
        let combat = package.join("tables/npc_combat.toml");
        write(&checkout.join("src/tables/npc_menus.toml"), "[[row]]\nid = 4\n");
        let staged = |name: &str| dir.path().join(name);

        // Combat rows without menus, or a table without rows, need no staged copy.
        write(&combat, "[[row]]\nid = 1\n");
        assert!(!prepare(&checkout, &staged("a")).unwrap());
        write(&combat, "title = \"none\"\n");
        assert!(!prepare(&checkout, &staged("b")).unwrap());
        // A table the packer would reject is reported with its path.
        write(&combat, "[[row]\n");
        let error = prepare(&checkout, &staged("c")).unwrap_err();
        assert!(error.to_string().contains("npc_combat.toml"), "{error}");
        // A menu reference written so that dropping its lines changes other data is refused.
        write(
            &combat,
            "[[row]]\nid = 1\nmenu = 4\nnote = \"\"\"\nmenu = 2\n\"\"\"\n",
        );
        let error = prepare(&checkout, &staged("d")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "could not isolate the unpublished npc_menus references"
        );
        fs::remove_file(&combat).unwrap();

        // Zone files are read through folders; a broken one names itself, and event names that are
        // not plain references are left alone.
        write(
            &package.join("zones/east/a.cszsrv"),
            "events = \"events/Bad Name.csevt\"\n",
        );
        write(
            &package.join("zones/east/b.cszsrv"),
            "events = \"../events/x.csevt\"\n",
        );
        assert!(!prepare(&checkout, &staged("e")).unwrap());
        write(&package.join("zones/east/c.cszsrv"), "events = [\n");
        let error = prepare(&checkout, &staged("f")).unwrap_err();
        assert!(error.to_string().contains("c.cszsrv"), "{error}");
        fs::remove_file(package.join("zones/east/c.cszsrv")).unwrap();

        // A draft event cannot be written through a linked events folder.
        write(
            &package.join("zones/d.cszsrv"),
            "events = \"events/draft.csevt\"\n",
        );
        write(&checkout.join("src/events/draft.csevt"), "format = 1\n");
        #[cfg(unix)]
        {
            let elsewhere = dir.path().join("elsewhere");
            fs::create_dir(&elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, package.join("events")).unwrap();
            let error = prepare(&checkout, &staged("g")).unwrap_err();
            assert_eq!(error.to_string(), "package/events must be a directory");
        }
    }
}
