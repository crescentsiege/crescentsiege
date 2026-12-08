//! Engine rule signatures and fallback data (ARCH-051, ARCH-052, ARCH-054, ARCH-055).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

mod c6;
mod c7;
mod items;
mod skills;
mod tooltip;
mod world;

pub use items::check_loot_owner_shape;
pub use skills::{check_class_change_offer_shape, check_skill_check_shape, check_status_values_duration};
pub use world::{check_npc_action_shape, check_warp_allowed_shape};

use crate::{MANIFEST_ID, MAX_FILE_BYTES, Problem, ProblemKind, Profile, ProfileSource, RULES_PREFIX};

/// A typed field in a rule signature or view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleField {
    pub name: String,
    pub ty: RuleType,
}

/// A value exchanged with a rule. Engine-provided views are read-only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuleType {
    Integer {
        min: u32,
        max: u32,
    },
    /// An exact Luau integer. WLD-111's u64 results are 0 to 2^53 − 1 (Q-372); a larger
    /// result is out of range and the call falls back.
    WideInteger {
        min: i64,
        max: i64,
    },
    Bool,
    String {
        max_len: usize,
    },
    /// A localized string ID (STR-002).
    StringId,
    /// A canonical unsigned decimal ID, represented as a string to preserve precision.
    DecimalId {
        min: String,
        max: String,
    },
    NumberOrString {
        max_len: usize,
    },
    Enum {
        values: Vec<String>,
    },
    List {
        item: Box<RuleType>,
        max_items: usize,
    },
    Rng,
    /// A read-only view with checked fields and additional fields passed through.
    OpenView {
        fields: Vec<RuleField>,
        /// Named fields supplied by the engine whose types are not checked by the rule host.
        untyped_fields: Vec<String>,
    },
    Number {
        min: f64,
        max: f64,
    },
    Map {
        value: Box<RuleType>,
        max_items: Option<u32>,
    },
    /// A map whose keys have the declared type rather than arbitrary string keys.
    KeyedMap {
        key: Box<RuleType>,
        value: Box<RuleType>,
        max_items: Option<u32>,
    },
    /// A read-only map with named entries and a common type for additional values.
    NamedMap {
        fields: Vec<RuleField>,
        value: Box<RuleType>,
        max_items: u32,
    },
    /// A set represented as name → true.
    Flags {
        values: Vec<String>,
    },
    /// A value matching one of the alternatives, including records distinguished by a tag.
    OneOf {
        variants: Vec<RuleType>,
    },
    Record {
        fields: Vec<RuleField>,
    },
    /// The combined item view of ITM-027, including the upgrade glow of ITM-082.
    ItemView,
    /// An effects table ID. Zero means absent. A glow ID must resolve to a `.csglow`.
    EffectId {
        glow: bool,
    },
    Rgba8,
    Optional {
        value: Box<RuleType>,
    },
}

/// A fallback output value. Arithmetic and input lookup are performed by the rule consumer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuleDefault {
    Bool {
        value: bool,
    },
    Integer {
        value: u32,
    },
    Number {
        value: f64,
    },
    /// `base + factor * (input.field - origin)`.
    ScaledInteger {
        input: String,
        field: String,
        base: u32,
        factor: u32,
        origin: u32,
    },
    Map {
        values: BTreeMap<String, RuleDefault>,
    },
    Name {
        value: String,
    },
    /// A tagged result with only its kind field set.
    Kind {
        value: String,
    },
    EmptyList,
    /// An absent optional output.
    Absent,
    /// A record whose fields each have a default.
    Record {
        fields: BTreeMap<String, RuleDefault>,
    },
    /// Return a positional argument verbatim.
    Argument {
        input: String,
    },
    /// Gameplay behavior supplied by the rule consumer. The generic script adapter uses
    /// the typed fallback when the server has not supplied that behavior.
    EngineComputed {
        fallback: Box<RuleDefault>,
    },
    /// Return the field verbatim, including absent optional values.
    InputField {
        input: String,
        field: String,
    },
}

/// The full signature and default for an engine rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleSignature {
    pub name: String,
    /// Positional arguments, in call order.
    pub inputs: Vec<RuleField>,
    /// Named fields in the result table.
    pub outputs: Vec<RuleField>,
    pub client_side: bool,
    /// Fallback values by output name.
    pub default: BTreeMap<String, RuleDefault>,
}

static ENGINE_RULES: LazyLock<Vec<RuleSignature>> = LazyLock::new(|| {
    let mut rules = vec![
        derive_stats(),
        weapon_visuals(),
        auto_equip_slot(),
        attack_distance(),
    ];
    let world = world::signatures();
    let skills = skills::signatures(&world);
    rules.extend(world);
    rules.extend(items::signatures());
    rules.extend(skills);
    rules.extend(c6::signatures());
    rules.extend(c7::signatures());
    rules.push(tooltip::signature());
    rules
});

/// Lists the rules understood by the engine.
pub fn engine_rules() -> &'static [RuleSignature] {
    ENGINE_RULES.as_slice()
}

/// Looks up the signature of an engine rule by its export name.
pub fn engine_rule(name: &str) -> Option<&'static RuleSignature> {
    engine_rules().iter().find(|rule| rule.name == name)
}

/// WAR-121's read-only realm view, available as `wars` in server rules and to shared
/// skill reset pricing on the client. Missing definitions have no entry.
pub fn wars_view() -> RuleField {
    world::wars_view()
}

pub(crate) type ReadRuleExports<'a> = dyn FnMut(&Profile, &str, &[u8]) -> Result<Vec<String>, String> + 'a;

pub(crate) fn bind(
    profile: &Profile,
    source: &dyn ProfileSource,
    files: &[String],
    mut read: Option<&mut ReadRuleExports<'_>>,
    problems: &mut Vec<Problem>,
) -> BTreeMap<String, String> {
    let mut bindings = BTreeMap::new();
    let Some(manifest) = profile.manifest() else {
        return bindings;
    };
    if manifest.profile_api.minor == 0 && read.is_none() {
        return bindings;
    }
    let unknown = |name: &str| ProblemKind::UnknownKey(format!("the engine defines no rule `{name}`"));
    for name in &manifest.parts.rules {
        if engine_rule(name).is_none() {
            problems.push(Problem::key(MANIFEST_ID, "parts.rules", unknown(name)));
        }
    }
    for file in files
        .iter()
        .filter(|id| id.starts_with(RULES_PREFIX) && id.ends_with(".luau"))
    {
        let result = (|| {
            let read = read
                .as_mut()
                .ok_or_else(|| ProblemKind::Invalid("loading a rule asset requires a Luau sandbox".into()))?;
            let bytes = source.read(file, MAX_FILE_BYTES).map_err(ProblemKind::Source)?;
            read(profile, file, &bytes).map_err(ProblemKind::Invalid)
        })();
        let names = match result {
            Ok(names) => names,
            Err(error) => {
                problems.push(Problem::file(file, error));
                continue;
            }
        };
        for name in names {
            if engine_rule(&name).is_none() {
                problems.push(Problem::key(file, &name, unknown(&name)));
            } else if let Some(previous) = bindings.get(&name) {
                let error = ProblemKind::Invalid(format!("rule already exported by `{previous}`"));
                problems.push(Problem::key(file, &name, error));
            } else {
                bindings.insert(name, file.clone());
            }
        }
    }
    bindings
}

fn field(name: &str, ty: RuleType) -> RuleField {
    RuleField {
        name: name.into(),
        ty,
    }
}

fn integer(min: u32, max: impl Into<u32>) -> RuleType {
    RuleType::Integer { min, max: max.into() }
}

fn number_map(max_items: Option<u32>) -> RuleType {
    RuleType::Map {
        value: Box::new(RuleType::Number {
            min: -f64::MAX,
            max: f64::MAX,
        }),
        max_items,
    }
}

fn derive_stats() -> RuleSignature {
    let number = |min, max| RuleType::Number { min, max };
    let per_level = |base, factor, origin| RuleDefault::ScaledInteger {
        input: "character".into(),
        field: "level".into(),
        base,
        factor,
        origin,
    };
    let default_int = |value| RuleDefault::Integer { value };
    RuleSignature {
        name: "derive_stats".into(),
        inputs: vec![world::character()],
        outputs: vec![
            field("hp_max", integer(1, u32::MAX)),
            field("mp_max", integer(0, u32::MAX)),
            field("attack_interval", number(0.1, 600.0)),
            field("attack_reach", number(0.0, 100.0)),
            field("attack_centre_limit", world::optional(number(0.0, 1_000.0))),
            field("values", number_map(Some(64))),
        ],
        client_side: false,
        default: [
            ("hp_max".into(), per_level(100, 10, 1)),
            ("mp_max".into(), per_level(50, 5, 1)),
            ("attack_interval".into(), RuleDefault::Number { value: 1.5 }),
            ("attack_reach".into(), RuleDefault::Number { value: 2.0 }),
            ("attack_centre_limit".into(), RuleDefault::Number { value: 0.0 }),
            (
                "values".into(),
                RuleDefault::Map {
                    values: [
                        ("attack".into(), per_level(10, 2, 0)),
                        ("defence".into(), per_level(0, 1, 0)),
                        ("accuracy".into(), default_int(100)),
                        ("evasion".into(), default_int(100)),
                    ]
                    .into(),
                },
            ),
        ]
        .into(),
    }
}

fn weapon_visuals() -> RuleSignature {
    let optional = |ty| RuleType::Optional { value: Box::new(ty) };
    let outputs = vec![
        field("glow_effect", optional(RuleType::EffectId { glow: true })),
        field("trail_colour", optional(RuleType::Rgba8)),
        field("hit_effect", optional(RuleType::EffectId { glow: false })),
    ];
    let default = outputs
        .iter()
        .map(|output| {
            let name = &output.name;
            (
                name.clone(),
                RuleDefault::InputField {
                    input: "item".into(),
                    field: name.clone(),
                },
            )
        })
        .collect();
    RuleSignature {
        name: "weapon_visuals".into(),
        inputs: vec![field("item", RuleType::ItemView)],
        outputs,
        client_side: true,
        default,
    }
}

fn auto_equip_slot() -> RuleSignature {
    RuleSignature {
        name: "auto_equip_slot".into(),
        inputs: vec![world::view("player"), field("item", RuleType::ItemView)],
        outputs: vec![field(
            "slot",
            RuleType::Optional {
                value: Box::new(integer(0, 31_u32)),
            },
        )],
        client_side: true,
        default: BTreeMap::from([(
            "slot".into(),
            RuleDefault::EngineComputed {
                fallback: Box::new(RuleDefault::Absent),
            },
        )]),
    }
}

/// IWN-025's built-in rule. Missing vacancies fall back to the first authored slot.
pub fn default_auto_equip_slot(slots: &[u16], mut unavailable: impl FnMut(u16) -> bool) -> Option<u16> {
    slots
        .iter()
        .copied()
        .find(|&slot| !unavailable(slot))
        .or_else(|| slots.first().copied())
}

fn attack_distance() -> RuleSignature {
    let radius = || RuleType::Number { min: 0.0, max: 100.0 };
    let id = || world::optional(integer(0, u32::MAX));
    let hands = || world::record([field("right", id()), field("left", id())]);
    RuleSignature {
        name: "attack_distance".into(),
        inputs: vec![
            field(
                "attacker",
                world::open_view(
                    vec![
                        field("radius", radius()),
                        field("form", id()),
                        field("hands", hands()),
                        field("inventory_hands", hands()),
                        field("form_siege", RuleType::Bool),
                    ],
                    &["equipment"],
                ),
            ),
            field(
                "target",
                world::open_view(vec![field("radius", radius())], &["template"]),
            ),
        ],
        outputs: vec![field("metres", world::optional(radius()))],
        client_side: true,
        default: BTreeMap::from([(
            "metres".into(),
            RuleDefault::EngineComputed {
                fallback: Box::new(RuleDefault::Absent),
            },
        )]),
    }
}
