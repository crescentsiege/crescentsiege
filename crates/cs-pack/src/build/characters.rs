use std::{collections::BTreeMap, path::Path};

use cs_formats::character::{
    Skeleton, Timeline, clips,
    descriptor::{self, Character, CharacterSet, JointProblem},
    part, plug,
};
use cs_pack_core::{AssetId, AssetKind, shown};

use super::Input;
use crate::files::{Context, Result};

pub(super) fn check_local_refs(
    inputs: &BTreeMap<AssetId, Input>,
    bytes: &BTreeMap<AssetId, Vec<u8>>,
) -> Result<()> {
    let assets = Assets { inputs, bytes };
    for (id, input) in inputs
        .iter()
        .filter(|(_, input)| input.kind.asset_kind == AssetKind::Character)
    {
        let path = input.path.as_path();
        let character = descriptor::parse(assets.data(id)?).at(path)?;
        let skeleton = assets
            .get(&character.skeleton, AssetKind::Skeleton, path)?
            .map(|(path, data)| {
                Skeleton::from_slice(data)
                    .at(path)
                    .map(|skeleton| (path, skeleton))
            })
            .transpose()?;
        if let Some((skeleton_path, skeleton)) = &skeleton {
            check_joints(&character, path, skeleton_path, skeleton, &assets)?;
        }

        if let Some((timeline_path, data)) = assets.get(&character.timeline, AssetKind::Animation, path)? {
            let timeline = Timeline::from_slice(data).at(timeline_path)?;
            if let Some((skeleton_path, skeleton)) = &skeleton {
                timeline.check_skeleton(skeleton).context(format_args!(
                    "{}: {} with {}",
                    shown(path),
                    shown(timeline_path),
                    shown(skeleton_path)
                ))?;
            }
            if let Some((clips_path, data)) = assets.get(&character.clips, AssetKind::Animation, path)? {
                clips::validate_with_timeline(data, &timeline).context(format_args!(
                    "{}: {} with {}",
                    shown(path),
                    shown(clips_path),
                    shown(timeline_path)
                ))?;
            }
        }
    }
    Ok(())
}

fn check_joints(
    character: &Character,
    path: &Path,
    skeleton_path: &Path,
    skeleton: &Skeleton,
    assets: &Assets<'_>,
) -> Result<()> {
    let mut plugs = BTreeMap::new();
    for (slot, entry) in &character.plugs {
        if let Some((plug_path, data)) = assets.get(&entry.plug, AssetKind::Plug, path)? {
            plugs.insert(slot, plug::parse(data).at(plug_path)?);
        }
    }
    let mut set = CharacterSet::new(character, skeleton);
    for (slot, plug) in &plugs {
        set = set.with_plug(slot, plug);
    }
    for issue in set.check().issues {
        // CHR-031 allows out-of-range plug indices: the plug is hidden.
        if issue.key.starts_with("plugs.") && matches!(issue.problem, JointProblem::OutOfRange { .. }) {
            continue;
        }
        return Err(format!("{} with {}: {issue}", shown(path), shown(skeleton_path)).into());
    }

    // Keep only one decoded part at a time. CharacterSet uses this same skin check.
    let parts = character
        .parts
        .iter()
        .map(|(slot, id)| (format!("parts.{slot}"), id))
        .chain(character.collision.iter().map(|id| ("collision".to_owned(), id)));
    for (key, id) in parts {
        if let Some((part_path, data)) = assets.get(id, AssetKind::Part, path)? {
            let part = part::read(data).at(part_path)?;
            if let Some(issue) = part.check_skeleton(skeleton).first() {
                return Err(format!(
                    "{}: {key} {} with {}: {issue}",
                    shown(path),
                    shown(part_path),
                    shown(skeleton_path)
                )
                .into());
            }
        }
    }
    Ok(())
}

struct Assets<'a> {
    inputs: &'a BTreeMap<AssetId, Input>,
    bytes: &'a BTreeMap<AssetId, Vec<u8>>,
}

impl<'a> Assets<'a> {
    fn data(&self, id: &AssetId) -> Result<&'a [u8]> {
        self.bytes
            .get(id)
            .map(Vec::as_slice)
            .ok_or_else(|| format!("{id}: missing asset data").into())
    }

    fn get(&self, id: &str, kind: AssetKind, owner: &Path) -> Result<Option<(&'a Path, &'a [u8])>> {
        let id = id.parse().at(owner)?;
        let Some(input) = self.inputs.get(&id) else {
            return Ok(None);
        };
        if input.kind.asset_kind != kind {
            return Err(format!(
                "{}: expected {kind} at {}, found {}",
                shown(owner),
                shown(&input.path),
                input.kind.asset_kind
            )
            .into());
        }
        Ok(Some((&input.path, self.data(&id)?)))
    }
}
