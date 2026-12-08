//! TOML codec and structural limits for layout assets.

use serde::Deserialize;

use crate::table::ids::{is_valid_asset_id, is_valid_string_id};

use super::{
    AreaKind, Entry, FORMAT_VERSION, Font, Layout, LayoutNode, MAX_DEPTH, MAX_NODES, MAX_RECT_COORD,
    NodeKind, NodeSounds, Rect, Residency, TextValue,
};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("layout TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("could not write layout TOML: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("{path}: {message}")]
    Invalid { path: String, message: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: u32,
    design_size: [u32; 2],
    root: toml::Table,
}

#[derive(Deserialize)]
struct NodeFields {
    #[serde(default)]
    id: String,
    rect: Rect,
    drag: Option<Rect>,
    #[serde(default)]
    role: u32,
    tooltip: Option<TextValue>,
    #[serde(default)]
    sounds: NodeSounds,
    #[serde(default)]
    resident: Residency,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    children: Vec<toml::Table>,
    #[serde(flatten)]
    kind: toml::Table,
}

#[derive(Deserialize)]
pub(super) struct EntryFields {
    #[serde(default)]
    password: bool,
    #[serde(default)]
    digits: bool,
    #[serde(default)]
    multi_line: bool,
    #[serde(default)]
    auto_scroll: bool,
    #[serde(default)]
    replace_on_first_key: bool,
    #[serde(default = "max_bytes")]
    max_bytes: u16,
    #[serde(flatten)]
    text: toml::Table,
}

impl TryFrom<EntryFields> for Entry {
    type Error = toml::de::Error;

    fn try_from(fields: EntryFields) -> Result<Self, Self::Error> {
        Ok(Self {
            text: fields.text.try_into()?,
            password: fields.password,
            digits: fields.digits,
            multi_line: fields.multi_line,
            auto_scroll: fields.auto_scroll,
            replace_on_first_key: fields.replace_on_first_key,
            max_bytes: fields.max_bytes,
        })
    }
}

pub(super) const fn white() -> u32 {
    u32::MAX
}

const fn max_bytes() -> u16 {
    u16::MAX
}

pub(super) mod string_id {
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::strings::StringId;

    pub fn serialize<S: Serializer>(id: &StringId, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&id.0)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<StringId, D::Error> {
        String::deserialize(deserializer).map(StringId)
    }
}

pub(super) mod literal {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Literal<T> {
        literal: T,
    }

    pub fn serialize<S: Serializer>(literal: &str, serializer: S) -> Result<S::Ok, S::Error> {
        Literal { literal }.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
        Literal::<String>::deserialize(deserializer).map(|value| value.literal)
    }
}

/// Read a UTF-8 layout and validate its data (LAY-001 to LAY-003).
pub fn read(bytes: &[u8]) -> Result<Layout, Error> {
    let document: Document = toml::from_slice(bytes)?;
    validate_header(document.format, document.design_size)?;
    Ok(Layout {
        format: document.format,
        design_size: document.design_size,
        root: read_node(document.root, "root", 1, &mut 0)?,
    })
}

/// Validate a layout asset (PKG-091).
pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    read(bytes).map(|_| ())
}

/// Validate a layout assembled in memory.
pub fn validate_layout(layout: &Layout) -> Result<(), Error> {
    validate_header(layout.format, layout.design_size)?;
    validate_tree(&layout.root, "root", 1, &mut 0)
}

/// Validate and write a layout as UTF-8 TOML, preserving child order.
pub fn write(layout: &Layout) -> Result<String, Error> {
    validate_layout(layout)?;
    Ok(toml::to_string(layout)?)
}

fn invalid(path: &str, message: impl ToString) -> Error {
    Error::Invalid {
        path: path.into(),
        message: message.to_string(),
    }
}

fn validate_header(format: u32, design_size: [u32; 2]) -> Result<(), Error> {
    if format != FORMAT_VERSION {
        return Err(invalid(
            "format",
            format_args!("unsupported layout version {format}"),
        ));
    }
    if design_size.contains(&0) {
        return Err(invalid("design_size", "dimensions must be positive"));
    }
    Ok(())
}

fn count_node(path: &str, depth: usize, count: &mut usize) -> Result<(), Error> {
    if depth > MAX_DEPTH {
        return Err(invalid(path, format_args!("layout exceeds depth {MAX_DEPTH}")));
    }
    *count += 1;
    if *count > MAX_NODES {
        return Err(invalid(path, format_args!("layout exceeds {MAX_NODES} nodes")));
    }
    Ok(())
}

fn read_node(table: toml::Table, path: &str, depth: usize, count: &mut usize) -> Result<LayoutNode, Error> {
    count_node(path, depth, count)?;
    let fields: NodeFields = table.try_into().map_err(|error| invalid(path, error))?;
    // Serde treats internally tagged unit variants as empty and may discard extra fields.
    let kind_name = fields.kind.get("kind").and_then(toml::Value::as_str);
    if matches!(kind_name, Some("static" | "tree" | "tree_node" | "tooltip"))
        && let Some(key) = fields.kind.keys().find(|key| key.as_str() != "kind")
    {
        return Err(invalid(path, format_args!("unknown field `{key}`")));
    }
    let kind = fields.kind.try_into().map_err(|error| invalid(path, error))?;
    let mut node = LayoutNode {
        kind,
        id: fields.id,
        rect: fields.rect,
        drag: fields.drag,
        role: fields.role,
        tooltip: fields.tooltip,
        sounds: fields.sounds,
        resident: fields.resident,
        hidden: fields.hidden,
        children: Vec::new(),
    };
    validate_node(&node, path)?;
    for (index, child) in fields.children.into_iter().enumerate() {
        let location = format!("{path}.children[{index}]");
        node.children.push(read_node(child, &location, depth + 1, count)?);
    }
    Ok(node)
}

fn validate_tree(node: &LayoutNode, path: &str, depth: usize, count: &mut usize) -> Result<(), Error> {
    count_node(path, depth, count)?;
    validate_node(node, path)?;
    for (index, child) in node.children.iter().enumerate() {
        let location = format!("{path}.children[{index}]");
        validate_tree(child, &location, depth + 1, count)?;
    }
    Ok(())
}

fn validate_node(node: &LayoutNode, path: &str) -> Result<(), Error> {
    rectangle(node.rect, path, "rect")?;
    if let Some(drag) = node.drag {
        rectangle(drag, path, "drag")?;
    }
    text_value(node.tooltip.as_ref(), path, "tooltip")?;
    for (key, id) in [
        ("sounds.open", &node.sounds.open),
        ("sounds.close", &node.sounds.close),
        ("sounds.hover", &node.sounds.hover),
        ("sounds.click", &node.sounds.click),
        ("sounds.typing", &node.sounds.typing),
    ] {
        asset_id(id.as_deref(), path, key)?;
    }

    match &node.kind {
        NodeKind::Image { texture, uv, fps, .. } => {
            asset_id(texture.as_deref(), path, "texture")?;
            if !uv.iter().all(|value| value.is_finite()) {
                return Err(invalid(path, "uv: texel coordinates must be finite"));
            }
            if !fps.is_finite() || *fps < 0.0 {
                return Err(invalid(path, "fps: expected a finite nonnegative frame rate"));
            }
        }
        NodeKind::Button { hit: Some(hit), .. } => rectangle(*hit, path, "hit")?,
        NodeKind::Area {
            area_kind: AreaKind::Name(name),
        } if name.trim().is_empty() => {
            return Err(invalid(path, "area_kind: expected a nonempty name"));
        }
        NodeKind::Text(text) | NodeKind::Entry(Entry { text, .. }) => {
            font(&text.font, path)?;
            text_value(text.text.as_ref(), path, "text")?;
        }
        NodeKind::List { font: value, .. } => font(value, path)?,
        _ => {}
    }
    Ok(())
}

fn rectangle(rect: Rect, path: &str, key: &str) -> Result<(), Error> {
    let [left, top, right, bottom] = rect;
    if !rect
        .iter()
        .all(|value| (-MAX_RECT_COORD..=MAX_RECT_COORD).contains(value))
    {
        return Err(invalid(
            path,
            format_args!("{key}: coordinates must be within ±{MAX_RECT_COORD} pixels"),
        ));
    }
    if right < left || bottom < top {
        return Err(invalid(path, format_args!("{key}: inverted rectangle")));
    }
    Ok(())
}

fn asset_id(id: Option<&str>, path: &str, key: &str) -> Result<(), Error> {
    if id.is_some_and(|id| !is_valid_asset_id(id)) {
        return Err(invalid(path, format_args!("{key}: invalid asset ID")));
    }
    Ok(())
}

fn text_value(value: Option<&TextValue>, path: &str, key: &str) -> Result<(), Error> {
    if let Some(TextValue::Id(id)) = value
        && !is_valid_string_id(&id.0)
    {
        return Err(invalid(path, format_args!("{key}: invalid string ID")));
    }
    Ok(())
}

fn font(font: &Font, path: &str) -> Result<(), Error> {
    if font.role.trim().is_empty() {
        return Err(invalid(path, "font.role: expected a nonempty name"));
    }
    if !font.size.is_finite() || font.size <= 0.0 {
        return Err(invalid(path, "font.size: expected a finite positive point size"));
    }
    Ok(())
}
