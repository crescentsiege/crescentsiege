//! `character` assets (spec/specs/15-characters.md §6): the strict TOML character descriptor (`*.cschr`,
//! CHR-050), its LOD threshold table (CHR-051) and its body layers (CHR-052), plus [`CharacterSet`], the
//! check of a descriptor (and optionally its plugs and parts) against its skeleton.
//!
//! Every reference to another asset is an asset ID (PKG-012). Part and plug slot names are profile data
//! (CHR-023): [`Character::check_part_slots`] and [`Character::check_plug_slots`] validate them against
//! the lists the caller passes. Joints are named by index or by name ([`JointRef`]); names are resolved
//! through the small [`JointNames`] trait, which the skeleton type implements.
//!
//! Format version [`FORMAT_VERSION`], documented in `docs/formats/character.md`
//! (`## Character descriptors`). A change to this API or to the data it accepts is a format change
//! (ARCH-012).

use std::collections::BTreeMap;
use std::fmt;
use std::ops::RangeInclusive;

use super::part::PartData;
pub use super::plug::{DescError, JointRef};
use super::plug::{
    Plug,
    toml_util::{self, Tbl, Writer},
};

/// The `character` format version.
pub const FORMAT_VERSION: u32 = 1;
/// The asset kind (PKG-082: `*.cschr`).
pub const KIND: &str = "character";
/// Largest descriptor accepted, checked before parsing.
pub const MAX_CHARACTER_BYTES: usize = 1024 * 1024;
/// Most part slots, and most plug slots, in one descriptor.
pub const MAX_SLOTS: usize = 64;
/// Longest slot name, in bytes.
pub const MAX_SLOT_NAME_BYTES: usize = 64;
/// Most crowding levels (rows of `lod.thresholds`).
pub const MAX_CROWDING_LEVELS: usize = 16;
/// Character LODs (`lod0` to `lod3`, CHR-020): the most thresholds in a row.
pub const LOD_LEVELS: usize = 4;

/// A skeleton's joints, as far as descriptors need them: the skeleton type implements this.
pub trait JointNames {
    /// The index (in the skin's `joints` array, CHR-001) of the joint named `name`.
    fn joint_index(&self, name: &str) -> Option<usize>;
    /// The number of joints.
    fn joint_count(&self) -> usize;
}

/// A plug in a slot (`[plugs]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlugEntry {
    /// The plug asset (`*.csplug`).
    pub plug: String,
    /// A joint that overrides the plug descriptor's `joint`, if any.
    pub joint: Option<JointRef>,
}

/// A joint range, `first` to `last` inclusive, in joint-index order (CHR-001, CHR-052).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JointRange {
    /// First joint.
    pub first: JointRef,
    /// Last joint.
    pub last: JointRef,
}

/// The body layers (CHR-052).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layers {
    /// `layers.lower`: the lower-body range.
    pub lower: Option<JointRange>,
    /// `layers.upper`: the upper-body range.
    pub upper: Option<JointRange>,
}

/// The LOD threshold table `lod.thresholds` (CHR-051): one row per crowding level, each with 1 to
/// [`LOD_LEVELS`] thresholds, finite and not negative.
#[derive(Debug, Clone, PartialEq)]
pub struct LodThresholds {
    rows: Vec<Vec<f32>>,
}

impl LodThresholds {
    /// Builds a table, applying the same rules as the parser.
    ///
    /// # Errors
    /// Too few or too many rows or thresholds, or a threshold that is negative or not finite.
    pub fn new(rows: Vec<Vec<f32>>) -> Result<LodThresholds, DescError> {
        const KEY: &str = "lod.thresholds";
        if rows.is_empty() || rows.len() > MAX_CROWDING_LEVELS {
            return Err(toml_util::field(
                KEY,
                format!("has {} rows; 1 to {MAX_CROWDING_LEVELS} are allowed", rows.len()),
            ));
        }
        for (r, row) in rows.iter().enumerate() {
            if row.is_empty() || row.len() > LOD_LEVELS {
                return Err(toml_util::field(
                    format!("{KEY}[{r}]"),
                    format!("has {} entries; 1 to {LOD_LEVELS} are allowed", row.len()),
                ));
            }
            if let Some(i) = row.iter().position(|t| !t.is_finite() || *t < 0.0) {
                return Err(toml_util::field(
                    format!("{KEY}[{r}][{i}]"),
                    "must be finite and not negative",
                ));
            }
        }
        Ok(LodThresholds { rows })
    }

    /// The rows, by crowding level.
    #[must_use]
    pub fn rows(&self) -> &[Vec<f32>] {
        &self.rows
    }

    /// The LOD for value `v` at crowding level `row` (CHR-051): the first i with `v` below
    /// `thresholds[row][i]`, or `None` (not drawn). A row past the last uses the last row; a NaN `v`
    /// gives `None`.
    #[must_use]
    pub fn lod(&self, row: usize, v: f32) -> Option<usize> {
        let r = self.rows.get(row).or_else(|| self.rows.last())?;
        r.iter().position(|t| v < *t)
    }
}

/// A character descriptor (CHR-050).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Character {
    /// `skeleton`: the skeleton asset.
    pub skeleton: String,
    /// `timeline`: the animation timeline asset.
    pub timeline: String,
    /// `clips`: the clip table asset (`*.csclips`).
    pub clips: String,
    /// `[parts]`: part assets by slot.
    pub parts: BTreeMap<String, String>,
    /// `[plugs]`: plugs by slot.
    pub plugs: BTreeMap<String, PlugEntry>,
    /// `collision`: the optional collision part (ray tests against large walkable characters).
    pub collision: Option<String>,
    /// `[layers]` (CHR-052).
    pub layers: Layers,
    /// `[lod]` (CHR-051); `None` uses the profile's table.
    pub lod: Option<LodThresholds>,
    /// `scale`: the default scale `[x, y, z]`, each finite and above 0 [1, 1, 1].
    pub scale: [f32; 3],
}

impl Character {
    /// A descriptor with the three required references and everything else empty or default.
    #[must_use]
    pub fn new(skeleton: impl Into<String>, timeline: impl Into<String>, clips: impl Into<String>) -> Self {
        Character {
            skeleton: skeleton.into(),
            timeline: timeline.into(),
            clips: clips.into(),
            parts: BTreeMap::new(),
            plugs: BTreeMap::new(),
            collision: None,
            layers: Layers::default(),
            lod: None,
            scale: [1.0; 3],
        }
    }

    /// Checks every part slot against the profile's slot names (`looks.part_slots`, CHR-023).
    ///
    /// # Errors
    /// The first slot that is not in `slots`, naming its key.
    pub fn check_part_slots<S: AsRef<str>>(&self, slots: &[S]) -> Result<(), DescError> {
        check_slots("parts", self.parts.keys(), slots)
    }

    /// Checks every plug slot against the profile's plug slot names.
    ///
    /// # Errors
    /// The first slot that is not in `slots`, naming its key.
    pub fn check_plug_slots<S: AsRef<str>>(&self, slots: &[S]) -> Result<(), DescError> {
        check_slots("plugs", self.plugs.keys(), slots)
    }

    /// Writes the descriptor as TOML. Optional fields at their defaults are left out; the output depends
    /// only on the value (ARCH-031), and [`parse`] reads it back to an equal [`Character`].
    #[must_use]
    pub fn to_toml(&self) -> String {
        let mut w = Writer::default();
        w.kv("skeleton", &toml_util::string(&self.skeleton));
        w.kv("timeline", &toml_util::string(&self.timeline));
        w.kv("clips", &toml_util::string(&self.clips));
        if let Some(c) = &self.collision {
            w.kv("collision", &toml_util::string(c));
        }
        if self.scale != [1.0; 3] {
            w.kv("scale", &toml_util::floats(&self.scale));
        }
        if !self.parts.is_empty() {
            w.table("parts");
            for (slot, id) in &self.parts {
                w.kv(slot, &toml_util::string(id));
            }
        }
        if !self.plugs.is_empty() {
            w.table("plugs");
            for (slot, e) in &self.plugs {
                let v = match &e.joint {
                    None => toml_util::string(&e.plug),
                    Some(j) => format!(
                        "{{ plug = {}, joint = {} }}",
                        toml_util::string(&e.plug),
                        toml_util::joint(j)
                    ),
                };
                w.kv(slot, &v);
            }
        }
        if let Some(lod) = &self.lod {
            w.table("lod");
            let rows: Vec<String> = lod.rows.iter().map(|r| toml_util::floats(r)).collect();
            w.kv("thresholds", &format!("[{}]", rows.join(", ")));
        }
        if self.layers != Layers::default() {
            w.table("layers");
            for (name, range) in [("lower", &self.layers.lower), ("upper", &self.layers.upper)] {
                if let Some(r) = range {
                    w.kv(
                        name,
                        &format!(
                            "{{ first = {}, last = {} }}",
                            toml_util::joint(&r.first),
                            toml_util::joint(&r.last)
                        ),
                    );
                }
            }
        }
        w.finish()
    }
}

fn check_slots<'a, S: AsRef<str>>(
    table: &str,
    used: impl Iterator<Item = &'a String>,
    slots: &[S],
) -> Result<(), DescError> {
    for slot in used {
        if !slots.iter().any(|s| s.as_ref() == slot) {
            let known: Vec<&str> = slots.iter().map(AsRef::as_ref).collect();
            return Err(toml_util::field(
                format!("{table}.{slot}"),
                format!(
                    "`{slot}` is not a slot of the profile (known: {})",
                    known.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

/// A summary of a valid descriptor, from [`validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CharacterInfo {
    /// [`FORMAT_VERSION`].
    pub format_version: u32,
    /// Part slots used.
    pub parts: usize,
    /// Plug slots used.
    pub plugs: usize,
}

/// Validates a `character` asset for `cs-pack build` (PKG-091). Slot names are checked separately, against
/// the profile ([`Character::check_part_slots`]).
///
/// # Errors
/// The first problem found.
pub fn validate(bytes: &[u8]) -> Result<CharacterInfo, DescError> {
    let c = parse(bytes)?;
    Ok(CharacterInfo {
        format_version: FORMAT_VERSION,
        parts: c.parts.len(),
        plugs: c.plugs.len(),
    })
}

const ROOT_KEYS: &[&str] = &[
    "skeleton",
    "timeline",
    "clips",
    "parts",
    "plugs",
    "collision",
    "layers",
    "lod",
    "scale",
];
const PLUG_ENTRY_KEYS: &[&str] = &["plug", "joint"];
const LOD_KEYS: &[&str] = &["thresholds"];
const LAYER_KEYS: &[&str] = &["lower", "upper"];
const RANGE_KEYS: &[&str] = &["first", "last"];

fn slot_name(t: &Tbl<'_>, slot: &str) -> Result<(), DescError> {
    if slot.is_empty() || slot.len() > MAX_SLOT_NAME_BYTES || slot.chars().any(char::is_control) {
        Err(t.err(
            slot,
            format!("a slot name must be 1 to {MAX_SLOT_NAME_BYTES} bytes without control characters"),
        ))
    } else {
        Ok(())
    }
}

fn slot_table<'a>(t: &Tbl<'a>, k: &str) -> Result<Option<Tbl<'a>>, DescError> {
    let Some(s) = t.table(k)? else {
        return Ok(None);
    };
    let n = s.inner().len();
    if n > MAX_SLOTS {
        return Err(t.err(k, format!("has {n} slots; at most {MAX_SLOTS} are allowed")));
    }
    Ok(Some(s))
}

/// Parses and validates a character descriptor (`*.cschr`).
///
/// # Errors
/// The file is too large, not UTF-8 or not TOML, or a key is unknown, missing or invalid
/// ([`DescError::Field`] names it).
pub fn parse(bytes: &[u8]) -> Result<Character, DescError> {
    let root = toml_util::parse_root(bytes, MAX_CHARACTER_BYTES)?;
    let t = Tbl::root(&root);
    t.allow(ROOT_KEYS)?;
    let mut c = Character::new(
        t.req_asset_id("skeleton")?,
        t.req_asset_id("timeline")?,
        t.req_asset_id("clips")?,
    );
    c.collision = t.asset_id("collision")?;
    if let Some(s) = t.floats::<3>("scale")? {
        if s.iter().any(|x| *x <= 0.0) {
            return Err(t.err("scale", "components must be above 0"));
        }
        c.scale = s;
    }
    if let Some(parts) = slot_table(&t, "parts")? {
        for slot in parts.inner().keys() {
            slot_name(&parts, slot)?;
            let id = parts.req_asset_id(slot)?;
            c.parts.insert(slot.clone(), id);
        }
    }
    if let Some(plugs) = slot_table(&t, "plugs")? {
        for (slot, v) in plugs.inner() {
            slot_name(&plugs, slot)?;
            let entry = match v {
                toml::Value::Table(e) => {
                    let e = Tbl::at(e, plugs.key(slot));
                    e.allow(PLUG_ENTRY_KEYS)?;
                    PlugEntry {
                        plug: e.req_asset_id("plug")?,
                        joint: e.joint_ref("joint")?,
                    }
                }
                other => PlugEntry {
                    plug: toml_util::asset_id_value(other, &plugs.key(slot)).map_err(|_| {
                        plugs.err(slot, "must be a plug asset ID or a table with `plug` and `joint`")
                    })?,
                    joint: None,
                },
            };
            c.plugs.insert(slot.clone(), entry);
        }
    }
    if let Some(lod) = t.table("lod")? {
        lod.allow(LOD_KEYS)?;
        let key = lod.key("thresholds");
        let v = lod
            .get("thresholds")
            .ok_or_else(|| lod.err("thresholds", "is required"))?;
        let rows_v = toml_util::array(v, &key, 1, MAX_CROWDING_LEVELS)?;
        let mut rows = Vec::with_capacity(rows_v.len());
        for (r, row) in rows_v.iter().enumerate() {
            let at = format!("{key}[{r}]");
            let a = toml_util::array(row, &at, 1, LOD_LEVELS)?;
            let mut out = Vec::with_capacity(a.len());
            for (i, x) in a.iter().enumerate() {
                let at = format!("{at}[{i}]");
                let f = toml_util::float_value(x, &at)?;
                if f < 0.0 {
                    return Err(toml_util::field(at, "must not be negative"));
                }
                out.push(f);
            }
            rows.push(out);
        }
        c.lod = Some(LodThresholds::new(rows)?);
    }
    if let Some(layers) = t.table("layers")? {
        layers.allow(LAYER_KEYS)?;
        let range = |k: &str| -> Result<Option<JointRange>, DescError> {
            let Some(r) = layers.table(k)? else {
                return Ok(None);
            };
            r.allow(RANGE_KEYS)?;
            let first = r
                .joint_ref("first")?
                .ok_or_else(|| r.err("first", "is required"))?;
            let last = r.joint_ref("last")?.ok_or_else(|| r.err("last", "is required"))?;
            if let (JointRef::Index(a), JointRef::Index(b)) = (&first, &last)
                && a > b
            {
                return Err(r.err("last", format!("joint {b} comes before `first` (joint {a})")));
            }
            Ok(Some(JointRange { first, last }))
        };
        c.layers = Layers {
            lower: range("lower")?,
            upper: range("upper")?,
        };
    }
    Ok(c)
}

/// What is wrong with a joint reference ([`JointIssue`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum JointProblem {
    /// No joint of the skeleton has this name.
    UnknownName,
    /// The index is not below the skeleton's joint count. For a plug this is legal: the plug is not drawn
    /// (CHR-031).
    OutOfRange {
        /// The skeleton's joint count.
        count: usize,
    },
    /// A layer range whose `last` comes before its `first`.
    Reversed,
    /// The lower and upper layer ranges share joints.
    Overlap,
    /// A part's skin joint whose name maps to another index in the skeleton.
    Mismatch {
        /// The index the skeleton gives the name.
        skeleton_index: usize,
    },
}

/// A dangling or inconsistent joint reference, found by [`CharacterSet::check`] or
/// [`PartData::check_skeleton`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JointIssue {
    /// Where the reference is, for example `layers.upper.first` or `plugs.right_hand.joint`.
    pub key: String,
    /// The reference.
    pub joint: JointRef,
    /// What is wrong.
    pub problem: JointProblem,
}

impl fmt::Display for JointIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (key, joint) = (&self.key, &self.joint);
        match &self.problem {
            JointProblem::UnknownName => write!(f, "{key}: {joint} is not in the skeleton"),
            JointProblem::OutOfRange { count } => {
                write!(
                    f,
                    "{key}: {joint} is out of range (the skeleton has {count} joints)"
                )
            }
            JointProblem::Reversed => write!(f, "{key}: the range ends ({joint}) before it starts"),
            JointProblem::Overlap => write!(f, "{key}: the lower and upper ranges overlap"),
            JointProblem::Mismatch { skeleton_index } => {
                write!(f, "{key}: {joint} is joint {skeleton_index} in the skeleton")
            }
        }
    }
}

/// Resolves `j` against `skeleton`.
///
/// # Errors
/// The name is unknown or the index out of range.
pub fn resolve_joint(j: &JointRef, skeleton: &dyn JointNames) -> Result<usize, JointProblem> {
    let count = skeleton.joint_count();
    let i = match j {
        JointRef::Index(i) => *i as usize,
        JointRef::Name(n) => skeleton.joint_index(n).ok_or(JointProblem::UnknownName)?,
    };
    if i < count {
        Ok(i)
    } else {
        Err(JointProblem::OutOfRange { count })
    }
}

/// The result of [`CharacterSet::check`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SetReport {
    /// The lower-body range as joint indices, when it resolved.
    pub lower: Option<RangeInclusive<usize>>,
    /// The upper-body range as joint indices, when it resolved.
    pub upper: Option<RangeInclusive<usize>>,
    /// Each plug slot's joint index, when known (the descriptor's override, else the plug descriptor's
    /// `joint` when that plug was supplied) and in range.
    pub plug_joints: BTreeMap<String, usize>,
    /// Every dangling or inconsistent joint reference, in key order.
    pub issues: Vec<JointIssue>,
}

impl SetReport {
    /// True when no issue was found.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.issues.is_empty()
    }
}

/// A character descriptor checked against its skeleton (and, when supplied, the plug descriptors and parts
/// it names): every joint name must exist and every index must be in range.
pub struct CharacterSet<'a> {
    character: &'a Character,
    skeleton: &'a dyn JointNames,
    plugs: BTreeMap<String, &'a Plug>,
    parts: BTreeMap<String, &'a PartData>,
}

impl fmt::Debug for CharacterSet<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CharacterSet")
            .field("character", self.character)
            .field("joint_count", &self.skeleton.joint_count())
            .field("plugs", &self.plugs.keys().collect::<Vec<_>>())
            .field("parts", &self.parts.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl<'a> CharacterSet<'a> {
    /// A set of `character` and its parsed `skeleton`.
    #[must_use]
    pub fn new(character: &'a Character, skeleton: &'a dyn JointNames) -> Self {
        CharacterSet {
            character,
            skeleton,
            plugs: BTreeMap::new(),
            parts: BTreeMap::new(),
        }
    }

    /// Adds the parsed plug descriptor of plug slot `slot`.
    #[must_use]
    pub fn with_plug(mut self, slot: &str, plug: &'a Plug) -> Self {
        self.plugs.insert(slot.to_owned(), plug);
        self
    }

    /// Adds the read part of part slot `slot` (use `collision` for the collision part).
    #[must_use]
    pub fn with_part(mut self, slot: &str, part: &'a PartData) -> Self {
        self.parts.insert(slot.to_owned(), part);
        self
    }

    /// Resolves every joint reference and reports each dangling one.
    #[must_use]
    pub fn check(&self) -> SetReport {
        let mut report = SetReport::default();
        let sk = self.skeleton;
        let mut issues = Vec::new();

        let mut range = |name: &str, r: &Option<JointRange>| -> Option<RangeInclusive<usize>> {
            let r = r.as_ref()?;
            let first = resolve_joint(&r.first, sk)
                .map_err(|p| issues.push(report_issue(format!("layers.{name}.first"), &r.first, p)))
                .ok();
            let last = resolve_joint(&r.last, sk)
                .map_err(|p| issues.push(report_issue(format!("layers.{name}.last"), &r.last, p)))
                .ok();
            let (a, b) = (first?, last?);
            if a > b {
                issues.push(report_issue(
                    format!("layers.{name}.last"),
                    &r.last,
                    JointProblem::Reversed,
                ));
                return None;
            }
            Some(a..=b)
        };
        report.lower = range("lower", &self.character.layers.lower);
        report.upper = range("upper", &self.character.layers.upper);
        if let (Some(l), Some(u), Some(r)) = (&report.lower, &report.upper, &self.character.layers.upper)
            && l.start() <= u.end()
            && u.start() <= l.end()
        {
            issues.push(report_issue(
                "layers.upper".into(),
                &r.first,
                JointProblem::Overlap,
            ));
        }

        for (slot, entry) in &self.character.plugs {
            let (key, joint) = match (&entry.joint, self.plugs.get(slot)) {
                (Some(j), _) => (format!("plugs.{slot}.joint"), j),
                (None, Some(p)) => (format!("plugs.{slot} ({}).joint", entry.plug), &p.joint),
                (None, None) => continue,
            };
            match resolve_joint(joint, sk) {
                Ok(i) => {
                    report.plug_joints.insert(slot.clone(), i);
                }
                Err(p) => issues.push(report_issue(key, joint, p)),
            }
        }
        for (slot, plug) in &self.plugs {
            if !self.character.plugs.contains_key(slot) {
                match resolve_joint(&plug.joint, sk) {
                    Ok(i) => {
                        report.plug_joints.insert(slot.clone(), i);
                    }
                    Err(p) => issues.push(report_issue(format!("plugs.{slot}.joint"), &plug.joint, p)),
                }
            }
        }
        for (slot, part) in &self.parts {
            for mut i in part.check_skeleton(sk) {
                i.key = if slot == "collision" {
                    format!("collision.{}", i.key)
                } else {
                    format!("parts.{slot}.{}", i.key)
                };
                issues.push(i);
            }
        }
        issues.sort_by(|a, b| a.key.cmp(&b.key));
        report.issues = issues;
        report
    }
}

fn report_issue(key: String, joint: &JointRef, problem: JointProblem) -> JointIssue {
    JointIssue {
        key,
        joint: joint.clone(),
        problem,
    }
}

impl JointNames for super::skeleton::Skeleton {
    fn joint_index(&self, name: &str) -> Option<usize> {
        self.joints()
            .iter()
            .position(|joint| joint.name.as_deref() == Some(name))
    }

    fn joint_count(&self) -> usize {
        self.joints().len()
    }
}
