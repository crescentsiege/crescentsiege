//! Journal page and FAQ presentation (HLP-016, HLP-017).

use super::{Controls, Topic, descendants};
use crate::m10::{field, profile_str, service_help, town::row_int};
use cs_formats::layout::{HorizontalAlign, NodeKind, Text, VerticalAlign};
use cs_profile::{Profile, ProfileValue};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    draw::{UiDrawList, UiQuad},
    input::CursorPosition,
    text::{TextDraw, TextError, TextMetrics},
    tree::UiTree,
};

#[derive(Debug, Default)]
pub(super) struct Views {
    page: Option<(Source, u32)>,
    faq: Option<u32>,
    results: Vec<(u32, String)>,
    searched: bool,
    selected: Option<usize>,
    position: i32,
    results_position: i32,
    pub(super) paint: Option<HelpPaint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Help,
    Faq,
}

pub(crate) struct View<'a> {
    row: &'a ProfileValue,
}

impl View<'_> {
    fn control(&self, tree: &UiTree, key: &str) -> Option<NodeId> {
        tree.find(field(self.row, key).and_then(profile_str)?.split('/'))
    }

    fn show(&self, tree: &mut UiTree, key: &str, show: bool) {
        if let Some(id) = self.control(tree, key) {
            tree.set_hidden(id, !show);
        }
    }

    fn show_replaced(&self, tree: &mut UiTree, show: bool) {
        if let Some(ProfileValue::List(paths)) = field(self.row, "replaces") {
            for path in paths.iter().filter_map(profile_str) {
                if let Some(id) = tree.find(path.split('/')) {
                    tree.set_hidden(id, !show);
                }
            }
        }
    }

    fn contains(&self, tree: &UiTree, key: &str, cursor: Option<CursorPosition>) -> bool {
        self.control(tree, key)
            .and_then(|id| tree.node(id))
            .is_some_and(|node| cursor.is_some_and(|point| cs_ui::placement::contains(node.rect, point)))
    }

    fn clicked(&self, tree: &UiTree, key: &str, frame: &UiFrame) -> bool {
        self.control(tree, key).is_some_and(|node| {
            frame.events.contains(&UiEvent::Click { node })
                || frame.input.left.release && self.contains(tree, key, frame.input.cursor)
        })
    }
}

pub(super) struct Config<'a> {
    help: Option<View<'a>>,
    faq_page: Option<View<'a>>,
    faq: Option<View<'a>>,
    /// The authored textures' level-0 sizes (LAY-022, Q-1942).
    image_sizes: Option<&'a crate::front::roles::ImageSizes>,
}

impl<'a> Config<'a> {
    pub(super) fn with_image_sizes(mut self, sizes: &'a crate::front::roles::ImageSizes) -> Self {
        self.image_sizes = Some(sizes);
        self
    }

    fn image_size(&self, id: &str) -> Option<[u32; 2]> {
        self.image_sizes?.size_of(id)
    }

    pub(super) fn new(profile: &'a Profile, tree: &mut UiTree) -> Self {
        let config = profile.list("nqp.helper.page_view").unwrap_or_default();
        let page = |faq| {
            config
                .iter()
                .find(|row| (field(row, "from").and_then(profile_str) == Some("faq")) == faq)
                .map(|row| View { row })
        };
        let result = Self {
            help: page(false),
            faq_page: page(true),
            faq: profile
                .get("nqp.helper.faq_view")
                .filter(|v| matches!(v, ProfileValue::Record(_)))
                .map(|row| View { row }),
            image_sizes: None,
        };
        for view in [&result.help, &result.faq_page, &result.faq]
            .into_iter()
            .flatten()
        {
            view.show(tree, "line", false);
            view.show(tree, "picture", false);
        }
        result
    }

    fn page(&self, source: Source) -> Option<&View<'_>> {
        match source {
            Source::Help => self.help.as_ref(),
            Source::Faq => self.faq_page.as_ref(),
        }
    }
}

impl Views {
    pub(super) fn in_faq(&self) -> bool {
        self.faq.is_some()
    }

    pub(super) fn reset(&mut self, tree: &mut UiTree, config: &Config<'_>, restore: bool) {
        self.close_page(tree, config, restore);
        if let Some(view) = &config.faq {
            if restore && self.faq.is_some() {
                view.show_replaced(tree, true);
            }
            view.show(tree, "group", false);
            view.show(tree, "results", false);
        }
        for view in [&config.help, &config.faq_page].into_iter().flatten() {
            view.show(tree, "group", false);
        }
        *self = Self::default();
    }

    fn close_page(&mut self, tree: &mut UiTree, config: &Config<'_>, restore: bool) -> bool {
        let Some((source, _)) = self.page.take() else {
            return false;
        };
        if let Some(view) = config.page(source) {
            view.show(tree, "group", false);
            if restore {
                view.show_replaced(tree, true);
            }
        }
        self.paint = None;
        self.position = 0;
        true
    }

    fn open_page(
        &mut self,
        tree: &mut UiTree,
        config: &Config<'_>,
        source: Source,
        topic: Topic<'_>,
    ) -> bool {
        let Some(view) = config.page(source) else {
            return false;
        };
        self.close_page(tree, config, true);
        view.show_replaced(tree, false);
        view.show(tree, "group", true);
        self.page = Some((source, topic.id));
        true
    }

    pub(super) fn open_topic(
        &mut self,
        tree: &mut UiTree,
        config: &Config<'_>,
        controls: &Controls,
        topic: Topic<'_>,
        resolve: &impl Fn(&str) -> String,
    ) -> bool {
        if topic.kind == "page" {
            return self.open_page(tree, config, Source::Help, topic);
        }
        let Some(view) = config.faq.as_ref().filter(|_| topic.kind == "faq") else {
            return false;
        };
        self.reset(tree, config, true);
        self.faq = Some(topic.id);
        view.show_replaced(tree, false);
        view.show(tree, "results", false);
        view.show(tree, "group", true);
        set_text(
            tree,
            view.control(tree, "title"),
            resolve("quests.help.faq_title"),
        );
        if let Some(search) = controls.search {
            tree.set_hidden(search, false);
            set_text(tree, Some(search), String::new());
            tree.focus_entry(Some(search));
        }
        true
    }

    fn search(
        &mut self,
        tree: &mut UiTree,
        config: &Config<'_>,
        controls: &Controls,
        topics: &[Topic<'_>],
        resolve: &impl Fn(&str) -> String,
    ) {
        let (Some(faq), Some(view)) = (self.faq, &config.faq) else {
            return;
        };
        self.close_page(tree, config, true);
        let query = controls
            .search
            .and_then(|id| tree.node(id)?.text.as_deref())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let below = descendants(topics, faq);
        self.results = topics
            .iter()
            .filter(|topic| topic.kind == "page" && below.contains(&topic.id))
            .filter_map(|topic| {
                let title = resolve(topic.title);
                title
                    .to_ascii_lowercase()
                    .contains(&query)
                    .then_some((topic.id, title))
            })
            .collect();
        self.searched = true;
        self.results_position = 0;
        self.selected = None;
        view.show(tree, "results", true);
        let title = if self.results.is_empty() {
            "quests.help.none"
        } else {
            "quests.help.faq_title"
        };
        set_text(tree, view.control(tree, "title"), resolve(title));
    }

    pub(super) fn input(
        &mut self,
        tree: &mut UiTree,
        config: &Config<'_>,
        controls: &Controls,
        topics: &[Topic<'_>],
        resolve: &impl Fn(&str) -> String,
        frame: &UiFrame,
    ) {
        if self.faq.is_some()
            && config.faq.as_ref().is_some_and(|view| {
                view.clicked(tree, "find", frame)
                    || controls
                        .search
                        .is_some_and(|node| frame.events.contains(&UiEvent::Submit { node }))
            })
        {
            self.search(tree, config, controls, topics, resolve);
        }
        if let Some((source, _)) = self.page
            && let Some(view) = config.page(source)
        {
            if view.clicked(tree, "back", frame)
                || frame.input.right.press && view.contains(tree, "group", frame.input.cursor)
            {
                self.close_page(tree, config, true);
            }
            return;
        }
        if self.faq.is_some()
            && self.searched
            && (frame.input.left.press || frame.input.left.double)
            && let Some(index) = self
                .paint
                .as_ref()
                .and_then(|paint| paint.hit(frame.input.cursor))
        {
            self.selected = Some(index);
            if frame.input.left.double
                && let Some((id, _)) = self.results.get(index)
                && let Some(topic) = topics.iter().find(|topic| topic.id == *id)
                && !self.open_page(tree, config, Source::Faq, *topic)
            {
                set_text(tree, controls.body, topic.body.map_or_else(String::new, resolve));
                if let Some(body) = controls.body {
                    tree.set_hidden(body, false);
                }
            }
        }
    }

    pub(super) fn render(
        &mut self,
        tree: &mut UiTree,
        config: &Config<'_>,
        topics: &[Topic<'_>],
        resolve: &impl Fn(&str) -> String,
        frame: &UiFrame,
        metrics: &mut impl TextMetrics,
    ) {
        self.paint = None;
        if let Some((source, id)) = self.page
            && let Some(view) = config.page(source)
            && let Some(topic) = topics.iter().find(|topic| topic.id == id)
        {
            let content = topic.body.map_or_else(String::new, resolve);
            let title = row_int(view.row, "title_colour").map(|colour| (resolve(topic.title), colour as u32));
            if let Some(node) = view.control(tree, "text") {
                let body = segments(&content)
                    .filter_map(|segment| match segment {
                        Segment::Text(s) => Some(s),
                        _ => None,
                    })
                    .collect::<String>();
                let mut spans = cs_formats::strings::markup::parse_with_policy(&body, metrics.unknown_tags());
                if let Some((title, colour)) = title {
                    let [_, r, g, b] = colour.to_be_bytes();
                    spans.insert(
                        0,
                        cs_formats::strings::markup::Span {
                            text: format!("{title}\n"),
                            style: cs_formats::strings::markup::Style {
                                bold: false,
                                colour: Some([r, g, b]),
                            },
                        },
                    );
                }
                if let Some(node) = tree.node_mut(node)
                    && let NodeKind::Text(spec) = &mut node.kind
                {
                    spec.single_line = false;
                    node.text = Some(spans.iter().map(|span| span.text.as_str()).collect());
                    if let ControlState::Text(state) = &mut node.control {
                        state.spans = Some(spans);
                        state.markup = true;
                    }
                }
                return;
            }
            if let Some(mut paint) = HelpPaint::new(tree, view) {
                if let Some((title, colour)) = title {
                    paint.text(title, Some(colour));
                }
                for segment in segments(&content) {
                    match segment {
                        Segment::Text(text) => {
                            let plain: String =
                                cs_formats::strings::markup::parse_with_policy(text, metrics.unknown_tags())
                                    .into_iter()
                                    .map(|span| span.text)
                                    .collect();
                            let lines = cs_ui::controls::text::plain_line_ranges(
                                metrics,
                                &paint.spec.font,
                                paint.scale,
                                &plain,
                                paint.width,
                            );
                            for line in lines.into_iter().filter_map(|range| plain.get(range)) {
                                paint.text(line.strip_prefix(' ').unwrap_or(line).to_owned(), None);
                            }
                        }
                        Segment::Picture(asset) => {
                            // LAY-022 (Q-1942): the picture keeps the authored `uv`'s fraction of the picture
                            // control's authored texture; one authored without a texture counts texels of it, or
                            // fractions of it when its four `uv` values all lie in 0 … 1 (Q-2302).
                            if let Some(node) = view.control(tree, "picture")
                                && let Some(quad) =
                                    tree.image_quad_as(node, asset, u32::MAX, |id| config.image_size(id))
                            {
                                paint.picture(quad);
                            }
                        }
                    }
                }
                paint.scroll(tree, view, &mut self.position, frame);
                self.paint = Some(paint);
            }
        } else if self.faq.is_some()
            && self.searched
            && let Some(view) = &config.faq
            && let Some(mut paint) = HelpPaint::new(tree, view)
        {
            for (index, (_, title)) in self.results.iter().enumerate() {
                paint.text(
                    title.clone(),
                    (self.selected == Some(index)).then_some(0xff7777ff),
                );
            }
            paint.scroll(tree, view, &mut self.results_position, frame);
            self.paint = Some(paint);
        }
    }
}

fn set_text(tree: &mut UiTree, node: Option<NodeId>, text: String) {
    if let Some(node) = node.and_then(|id| tree.node_mut(id)) {
        node.text = Some(text);
    }
}

enum Segment<'a> {
    Text(&'a str),
    Picture(&'a str),
}

fn segments(mut input: &str) -> impl Iterator<Item = Segment<'_>> {
    let mut picture = None;
    std::iter::from_fn(move || {
        if let Some(asset) = picture.take() {
            return Some(Segment::Picture(asset));
        }
        if input.is_empty() {
            return None;
        }
        let Some((prefix, rest)) = input.split_once("<image=") else {
            return Some(Segment::Text(std::mem::take(&mut input)));
        };
        let Some((asset, tail)) = rest.split_once('>') else {
            return Some(Segment::Text(std::mem::take(&mut input)));
        };
        input = tail;
        if prefix.is_empty() {
            return Some(Segment::Picture(asset));
        }
        picture = Some(asset);
        Some(Segment::Text(prefix))
    })
}

#[derive(Clone, Debug)]
pub(crate) struct HelpPaint {
    pub(crate) root: NodeId,
    clip: [f32; 4],
    region: [i32; 4],
    spec: Text,
    scale: f32,
    width: f32,
    height: f32,
    min: f32,
    gap: f32,
    end: f32,
    y: f32,
    scroll: i32,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug)]
enum Entry {
    Text { y: f32, value: String, colour: u32 },
    Picture { quad: UiQuad },
}

impl HelpPaint {
    fn new(tree: &mut UiTree, view: &View<'_>) -> Option<Self> {
        let node = view.control(tree, "tree")?;
        let region @ [l, t, r, b] = tree.node(node)?.rect;
        let line = tree.node(view.control(tree, "line")?)?;
        let [ll, lt, lr, lb] = line.rect;
        let NodeKind::Text(spec) = &line.kind else {
            return None;
        };
        let scale = tree.scale().factor() as f32;
        Some(Self {
            root: tree.root()?,
            clip: [l as f32, (t - 3) as f32, r as f32, (b + 3) as f32],
            region,
            spec: spec.clone(),
            scale,
            width: (lr - ll) as f32,
            height: (lb - lt) as f32,
            min: row_int(view.row, "min_pitch").unwrap_or(0) as f32 * scale,
            gap: row_int(view.row, "line_gap").unwrap_or(3) as f32 * scale,
            end: t as f32,
            y: t as f32,
            scroll: 0,
            entries: Vec::new(),
        })
    }

    fn text(&mut self, value: String, colour: Option<u32>) {
        self.entries.push(Entry::Text {
            y: self.y,
            value,
            colour: colour.unwrap_or(self.spec.colour),
        });
        self.end = self.y + self.height;
        self.y += self.height.max(self.min) + self.gap;
    }

    fn picture(&mut self, mut quad: UiQuad) {
        let [l, t, r, b] = quad.rect;
        let x = self.clip[0] + 3.0;
        let h = b - t;
        quad.rect = [x, self.y, x + r - l, self.y + h];
        self.entries.push(Entry::Picture { quad });
        self.end = self.y + h;
        self.y += h.max(self.min) + self.gap;
    }

    fn scroll(&mut self, tree: &mut UiTree, view: &View<'_>, pos: &mut i32, frame: &UiFrame) {
        let bar = view.control(tree, "scroll");
        let slider = bar.and_then(|node| service_help::scrollbar(tree, node));
        let step = row_int(view.row, "scroll_step")
            .map_or(self.height + self.gap, |step| step as f32 * self.scale) as i32;
        let wheel = if view.contains(tree, "group", frame.input.cursor)
            || view.contains(tree, "results", frame.input.cursor)
        {
            frame.input.wheel[1] as i32
        } else {
            0
        };
        let max = ((self.end - self.region[3] as f32).ceil() as i32).max(0);
        let changed = frame.events.iter().find_map(|event| match event {
            UiEvent::ValueChanged { node, value } if Some(*node) == bar || Some(*node) == slider => {
                Some(*value)
            }
            _ => None,
        });
        *pos = changed
            .unwrap_or_else(|| pos.saturating_sub(wheel.saturating_mul(step)))
            .clamp(0, max);
        self.scroll = *pos;
        if let Some(node) = bar.and_then(|id| tree.node_mut(id))
            && let ControlState::Scrollbar(state) = &mut node.control
        {
            state.line = step;
        }
        if let Some(node) = slider.and_then(|id| tree.node_mut(id))
            && let ControlState::Slider(state) = &mut node.control
        {
            state.page = step.saturating_mul(2);
            state.set(0, max, *pos);
        }
    }

    fn hit(&self, cursor: Option<CursorPosition>) -> Option<usize> {
        let cursor = cursor?;
        if !cs_ui::placement::contains(self.region, cursor) {
            return None;
        }
        let y = cursor.y as f32 + self.scroll as f32;
        self.entries.iter().position(
            |entry| matches!(entry, Entry::Text { y: top, .. } if (*top..*top+self.height).contains(&y)),
        )
    }

    pub(crate) fn draw(
        &self,
        controls: &mut cs_ui::controls::Controls,
        list: &mut UiDrawList,
    ) -> Result<(), TextError> {
        let x = self.clip[0] + 3.0;
        for entry in &self.entries {
            match entry {
                Entry::Text { y, value, colour } => {
                    let y = *y - self.scroll as f32;
                    if y + self.height <= self.clip[1] || y >= self.clip[3] {
                        continue;
                    }
                    let m = controls
                        .text_metrics()
                        .measure(&self.spec.font, self.scale, value);
                    let dx = match self.spec.align {
                        HorizontalAlign::Left => 0.0,
                        HorizontalAlign::Centre => ((self.width - m.width) * 0.5).max(0.0),
                        HorizontalAlign::Right => (self.width - m.width).max(0.0),
                    };
                    let dy = match self.spec.valign {
                        VerticalAlign::Top => 0.0,
                        VerticalAlign::Middle => (self.height - m.line_height) * 0.5,
                        VerticalAlign::Bottom => self.height - m.line_height,
                    };
                    let [l, t, r, b] = self.clip;
                    controls.draw_overlay_text(
                        list,
                        &self.spec.font,
                        self.scale,
                        value,
                        (
                            TextDraw {
                                origin: [x + dx, y + dy],
                                colour: *colour,
                                drop_shadow: self.spec.shadow,
                                ..TextDraw::default()
                            },
                            Some([l, t, r.min(x + self.width), b]),
                        ),
                    )?;
                }
                Entry::Picture { quad } => {
                    let mut quad = quad.clone();
                    let [l, t, r, b] = quad.rect;
                    quad.rect = [l, t - self.scroll as f32, r, b - self.scroll as f32];
                    if let Some(quad) = clip_picture(quad, self.clip) {
                        list.quads.push(quad);
                    }
                }
            }
        }
        Ok(())
    }
}

fn clip_picture(mut quad: UiQuad, [l, t, r, b]: [f32; 4]) -> Option<UiQuad> {
    let [x, y, x1, y1] = quad.rect;
    let [left, top, right, bottom] = [x.max(l), y.max(t), x1.min(r), y1.min(b)];
    if !(left < right && top < bottom) {
        return None;
    }
    let [u, v, u1, v1] = quad.uv;
    let du = (u1 - u) / (x1 - x);
    let dv = (v1 - v) / (y1 - y);
    quad.uv = [
        u + (left - x) * du,
        v + (top - y) * dv,
        u + (right - x) * du,
        v + (bottom - y) * dv,
    ];
    quad.rect = [left, top, right, bottom];
    Some(quad)
}

#[cfg(test)]
mod tests {
    use super::super::{Controls, HelpTab};
    use super::*;
    use cs_formats::layout::Font;
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, helper::HelpMenu, profile_schema},
    };
    use cs_ui::{placement::UiScale, text::TextMeasurement};

    /// Fixed-pitch text measurement: 6 px per character, 12 px lines.
    struct Mono;

    impl TextMetrics for Mono {
        fn measure(&mut self, _: &Font, _: f32, text: &str) -> TextMeasurement {
            TextMeasurement {
                width: text.chars().count() as f32 * 6.0,
                line_height: 12.0,
                ..Default::default()
            }
        }
    }

    const VIEWS: &str = r#"
[nqp.helper]
tabs=[{tab='help',groups=['list']}]
page_view=[
    {from='help',group='page',replaces=['list'],tree='page/lines',line='page/line',picture='page/picture',back='page/back',title_colour=0xff00ff00,min_pitch=22,line_gap=4},
    {from='faq',group='answer',replaces=['faq/results'],text='answer/text',back='answer/back',title_colour=0xff00ff00},
]
faq_view={group='faq',replaces=['list'],title='faq/title',find='faq/find',results='faq/results',tree='faq/results/tree',line='faq/results/line',min_pitch=20,line_gap=5}
"#;

    const LAYOUT: &str = r#"format=1
design_size=[800,600]
[root]
id='root'
kind='window'
rect=[0,0,400,300]
[[root.children]]
id='list'
kind='window'
rect=[0,30,350,260]
[[root.children.children]]
id='topic'
kind='button'
rect=[0,0,105,20]
[[root.children.children.children]]
id='title'
kind='text'
font={role='ui',size=12}
rect=[0,0,105,20]
[[root.children.children]]
id='tree_help'
kind='tree'
rect=[108,0,340,230]
[[root.children.children.children]]
id='node'
kind='tree_node'
rect=[0,0,0,0]
[[root.children.children.children.children]]
id='plus'
kind='button'
role=0
rect=[0,0,23,23]
[[root.children.children.children.children]]
id='minus'
kind='button'
role=1
rect=[0,0,23,23]
[[root.children.children]]
id='txt_default'
kind='text'
font={role='ui',size=12}
colour=0xff102030
rect=[0,0,180,19]
[[root.children.children]]
id='txt_help'
kind='text'
font={role='ui',size=12}
rect=[108,120,290,160]
[[root.children.children]]
id='txt_back'
kind='button'
rect=[0,130,100,160]
[[root.children]]
id='page'
kind='window'
rect=[110,30,360,230]
[[root.children.children]]
id='lines'
kind='tree'
rect=[0,0,200,80]
[[root.children.children]]
id='line'
kind='text'
font={role='ui',size=12}
rect=[0,0,105,16]
[[root.children.children]]
id='picture'
kind='image'
rect=[0,0,19,20]
[[root.children.children]]
id='back'
kind='button'
rect=[0,95,90,115]
[[root.children]]
id='faq'
kind='window'
rect=[0,30,360,230]
hidden=true
[[root.children.children]]
id='edit_find'
kind='entry'
font={role='ui',size=12}
rect=[0,0,180,24]
[[root.children.children]]
id='find'
kind='button'
rect=[190,0,260,24]
[[root.children.children]]
id='title'
kind='text'
font={role='ui',size=12}
rect=[0,24,190,45]
[[root.children.children]]
id='results'
kind='window'
rect=[0,46,200,135]
[[root.children.children.children]]
id='tree'
kind='tree'
rect=[0,0,200,80]
[[root.children.children.children]]
id='line'
kind='text'
font={role='ui',size=12}
rect=[0,0,160,18]
[[root.children]]
id='answer'
kind='window'
rect=[0,30,355,230]
[[root.children.children]]
id='text'
kind='text'
font={role='ui',size=12}
rect=[0,0,200,100]
[[root.children.children]]
id='back'
kind='button'
rect=[0,105,90,130]
[[root.children.children]]
id='lines'
kind='tree'
rect=[0,0,200,80]
[[root.children.children]]
id='line'
kind='text'
font={role='ui',size=12}
rect=[0,0,105,16]
[[root.children.children]]
id='picture'
kind='image'
rect=[0,0,19,20]
"#;

    /// Both page views and the FAQ view with line (and picture) templates, as for HLP-014's hidden templates.
    const TEMPLATES: &str = r#"
[nqp.helper]
tabs=[{tab='help',groups=['list']}]
page_view=[
    {from='help',group='page',replaces=['list'],tree='page/lines',line='page/line',picture='page/picture',back='page/back'},
    {from='faq',group='answer',replaces=['faq/results'],tree='answer/lines',line='answer/line',picture='answer/picture',back='answer/back'},
]
faq_view={group='faq',replaces=['list'],title='faq/title',find='faq/find',results='faq/results',tree='faq/results/tree',line='faq/results/line'}
"#;

    fn profile(helper: &str) -> Profile {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='help-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party_ui']",
            )
            .with("profile/ui/quests_party.toml", helper);
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    fn topic(id: u32, parent: Option<u32>, kind: &'static str, title: &'static str) -> Topic<'static> {
        Topic {
            id,
            parent,
            kind,
            title,
            body: (kind == "page").then_some(if id == 2 { "fx.body" } else { "fx.short" }),
            order: u64::from(id),
        }
    }

    fn topics() -> Vec<Topic<'static>> {
        vec![
            topic(1, None, "menu", "fx.menu"),
            topic(2, Some(1), "page", "fx.page"),
            topic(3, None, "faq", "fx.faq"),
            topic(4, Some(3), "page", "fx.alpha"),
            topic(5, Some(3), "page", "fx.beta"),
            topic(6, None, "menu", "fx.leaf"),
        ]
    }

    fn resolve(id: &str) -> String {
        match id {
            "fx.menu" => "Menu",
            "fx.page" => "Page",
            "fx.faq" => "Questions",
            "fx.alpha" => "Alpha road",
            "fx.beta" => "Beta ROAD",
            "fx.leaf" => "A title much wider than its button",
            "fx.body" => "First<br> Second<image=tex/one.ktx2>After<br><br>End<br>",
            "fx.short" => "Short <image=tex/two.ktx2>answer",
            "quests.help.faq_title" => "Find",
            "quests.help.none" => "None",
            other => other,
        }
        .to_owned()
    }

    fn fixture(helper: &str) -> (Profile, UiTree) {
        let layout = cs_formats::layout::read(LAYOUT.as_bytes()).unwrap();
        (profile(helper), UiTree::new(&layout.root, UiScale::default()))
    }

    fn controls(tree: &UiTree) -> Controls {
        controls_for(tree, LAYOUT)
    }

    /// The controls as `helper_help_input` finds them, the tree template's buttons from `layout`.
    fn controls_for(tree: &UiTree, layout: &str) -> Controls {
        let tree_help = tree.find(["list", "tree_help"]);
        let layout = cs_formats::layout::read(layout.as_bytes()).unwrap();
        Controls {
            tree: tree_help,
            body: tree.find(["list", "txt_help"]),
            search: tree.find(["faq", "edit_find"]),
            back: tree.find(["list", "txt_back"]),
            row: super::super::row_template(tree, tree_help),
            heading: crate::front::nqp_runtime::tree_heading_buttons(tree, &layout.root, tree_help.unwrap()),
        }
    }

    fn shown(tree: &UiTree, path: &str) -> bool {
        tree.is_visible(tree.find(path.split('/')).unwrap())
    }

    fn checked(tree: &UiTree, id: NodeId) -> bool {
        matches!(&tree.node(id).unwrap().control, ControlState::Button(button) if button.checked())
    }

    fn row_topics(tab: &HelpTab) -> Vec<u32> {
        tab.rows.iter().map(|&(_, topic)| topic).collect()
    }

    fn click(node: NodeId) -> UiEvent {
        UiEvent::Click { node }
    }

    fn texts(paint: &HelpPaint) -> Vec<(f32, String)> {
        paint
            .entries
            .iter()
            .map(|entry| match entry {
                Entry::Text { y, value, .. } => (*y, value.clone()),
                Entry::Picture { quad } => (quad.rect[1], format!("{:?}", quad.texture.asset_id())),
            })
            .collect()
    }

    #[test]
    fn hlp_015_help_menu_copies_the_template_per_top_level_topic() {
        let (profile, mut tree) = fixture("[nqp.helper]\ntabs=[{tab='help',groups=['list']}]");
        let config = Config::new(&profile, &mut tree);
        let controls = controls(&tree);
        let topics = topics();
        let menu = HelpMenu {
            template: "list/topic".into(),
            origin: [5, 7],
            step: [2, 25],
        };
        let template = tree.find(["list", "topic"]).unwrap();
        let list = tree.find(["list"]).unwrap();
        let children = tree.node(list).unwrap().children().len();
        let mut tab = HelpTab::default();
        for _ in 0..2 {
            // Each showing replaces the previous copies.
            tab.show(&mut tree, &controls, Some(&menu), &topics, &resolve);
            assert_eq!(tree.node(list).unwrap().children().len(), children + 3);
        }
        assert!(!tree.is_visible(template));
        let [left, top, ..] = tree.node(list).unwrap().rect;
        let [tl, tt, tr, tb] = tree.node(template).unwrap().rect;
        let copies: Vec<_> = tab.copies.clone();
        assert_eq!(
            copies.iter().map(|&(_, topic)| topic).collect::<Vec<_>>(),
            [1, 3, 6]
        );
        // The copies follow the template among its siblings, in topic order.
        let siblings = tree.node(list).unwrap().children().to_vec();
        let at = siblings.iter().position(|&id| id == template).unwrap();
        assert_eq!(
            siblings[at + 1..at + 4],
            copies.iter().map(|&(id, _)| id).collect::<Vec<_>>()[..]
        );
        for (n, &(copy, topic)) in copies.iter().enumerate() {
            let n = n as i32;
            let node = tree.node(copy).unwrap();
            assert_eq!(
                node.rect,
                [
                    left + 5 + 2 * n,
                    top + 7 + 25 * n,
                    left + 5 + 2 * n + tr - tl,
                    top + 7 + 25 * n + tb - tt
                ]
            );
            assert!(!checked(&tree, copy), "copy {n} starts unchecked");
            let label = tree.node(node.children()[0]).unwrap();
            let title = topics.iter().find(|row| row.id == topic).unwrap().title;
            assert_eq!(label.text.as_deref(), Some(resolve(title).as_str()));
            // A caption wider than the template keeps the template's text rectangle (it is cut when drawn).
            assert_eq!(label.rect[2] - label.rect[0], tr - tl);
        }
        // The first topic's children are listed although its copy is unchecked.
        assert_eq!(row_topics(&tab), [2]);

        let (faq, menu_copy, leaf) = (copies[1].0, copies[0].0, copies[2].0);
        tab.event(&mut tree, &controls, &config, &topics, &resolve, &click(faq));
        assert!(checked(&tree, faq) && !checked(&tree, menu_copy) && !checked(&tree, leaf));
        // Without a FAQ view, a `faq` topic shows the search in the list: every page below it.
        assert!(!tree.node(controls.search.unwrap()).unwrap().hidden);
        assert_eq!(row_topics(&tab), [4, 5]);
        tab.event(
            &mut tree,
            &controls,
            &config,
            &topics,
            &resolve,
            &click(menu_copy),
        );
        assert!(checked(&tree, menu_copy) && !checked(&tree, faq));
        assert_eq!(row_topics(&tab), [2]);
        // The chosen topic is the highest level shown: going up from it does nothing.
        let back = controls.back.unwrap();
        tab.event(&mut tree, &controls, &config, &topics, &resolve, &click(back));
        assert_eq!(tab.current, Some(1));
        assert_eq!(row_topics(&tab), [2]);
        // A `menu` without children lists nothing more.
        tab.event(&mut tree, &controls, &config, &topics, &resolve, &click(leaf));
        assert!(checked(&tree, leaf));
        assert!(row_topics(&tab).is_empty());
        // Showing another tab removes the copies.
        tab.clear(&mut tree, &controls);
        assert_eq!(tree.node(list).unwrap().children().len(), children);
        assert!(tab.copies.is_empty());
    }

    #[test]
    fn hlp_016_page_view_lays_out_lines_and_pictures_scrolls_and_restores_the_list() {
        let (profile, mut tree) = fixture(VIEWS);
        let config = Config::new(&profile, &mut tree);
        let controls = controls(&tree);
        let topics = topics();
        let mut tab = HelpTab::default();
        tab.show(&mut tree, &controls, None, &topics, &resolve);
        // `line` and `picture` stay hidden; the page group starts hidden.
        assert!(!shown(&tree, "page/line") && !shown(&tree, "page/picture"));
        tab.views.reset(&mut tree, &config, false);
        assert!(!shown(&tree, "page"));
        let (row, _) = tab.rows[0];
        let tree_help = controls.tree.unwrap();
        let open = UiEvent::TreeSelected {
            node: tree_help,
            selected: row,
        };
        tab.event(&mut tree, &controls, &config, &topics, &resolve, &open);
        assert!(shown(&tree, "page"));
        assert!(!shown(&tree, "list"));
        let frame = UiFrame::default();
        tab.views
            .render(&mut tree, &config, &topics, &resolve, &frame, &mut Mono);
        let paint = tab.views.paint.clone().unwrap();
        let [l, t, _, b] = tree.node(tree.find(["page", "lines"]).unwrap()).unwrap().rect;
        let t = t as f32;
        // Pitch is max(height 16, min_pitch 22) + line_gap 4; the picture is 20 high.
        assert_eq!(
            texts(&paint),
            [
                (t, "Page".to_owned()),
                (t + 26.0, "First".to_owned()),
                (t + 52.0, "Second".to_owned()),
                (t + 78.0, "Some(\"tex/one.ktx2\")".to_owned()),
                (t + 104.0, "After".to_owned()),
                (t + 130.0, String::new()),
                (t + 156.0, "End".to_owned()),
            ]
        );
        assert!(matches!(
            paint.entries[0],
            Entry::Text {
                colour: 0xff00ff00,
                ..
            }
        ));
        let Entry::Picture { quad } = &paint.entries[3] else {
            panic!("picture entry")
        };
        // Pictures take the picture control's size, at the tree's left + 3.
        assert_eq!(quad.rect, [l as f32 + 3.0, t + 78.0, l as f32 + 22.0, t + 98.0]);
        // Scroll range: last entry's bottom − the tree's top − the tree's height.
        let max = (t + 156.0 + 16.0 - b as f32).ceil() as i32;
        let group = tree.node(tree.find(["page"]).unwrap()).unwrap().rect;
        let inside = Some(CursorPosition {
            x: f64::from(group[0] + 5),
            y: f64::from(group[1] + 5),
        });
        let mut wheel = UiFrame::default();
        wheel.input.cursor = inside;
        wheel.input.wheel = [0.0, -1.0];
        tab.views
            .render(&mut tree, &config, &topics, &resolve, &wheel, &mut Mono);
        // The default step is the line's height + line_gap.
        assert_eq!(tab.views.position, 20);
        wheel.input.wheel = [0.0, -10.0];
        tab.views
            .render(&mut tree, &config, &topics, &resolve, &wheel, &mut Mono);
        assert_eq!(tab.views.position, max);

        // `back` closes the view and shows the list as it was.
        let rows = row_topics(&tab);
        let back = tree.find(["page", "back"]).unwrap();
        let mut frame = UiFrame::default();
        frame.events.push(click(back));
        tab.views
            .input(&mut tree, &config, &controls, &topics, &resolve, &frame);
        assert!(!shown(&tree, "page") && shown(&tree, "list"));
        assert_eq!(row_topics(&tab), rows);
        // A right click inside the group closes it too, and reopening starts at the top.
        tab.event(&mut tree, &controls, &config, &topics, &resolve, &open);
        tab.views
            .render(&mut tree, &config, &topics, &resolve, &frame, &mut Mono);
        assert_eq!(tab.views.position, 0);
        let mut right = UiFrame::default();
        right.input.cursor = inside;
        right.input.right.press = true;
        tab.views
            .input(&mut tree, &config, &controls, &topics, &resolve, &right);
        assert!(!shown(&tree, "page") && shown(&tree, "list"));
        // Showing a tab closes it as well.
        tab.event(&mut tree, &controls, &config, &topics, &resolve, &open);
        tab.views.reset(&mut tree, &config, true);
        assert!(!shown(&tree, "page") && shown(&tree, "list"));
    }

    #[test]
    fn hlp_017_faq_view_searches_ignoring_case_and_opens_pages_in_its_own_view() {
        let (profile, mut tree) = fixture(VIEWS);
        let config = Config::new(&profile, &mut tree);
        let controls = controls(&tree);
        let topics = topics();
        let menu = HelpMenu {
            template: "list/topic".into(),
            origin: [0, 0],
            step: [0, 25],
        };
        let mut tab = HelpTab::default();
        tab.show(&mut tree, &controls, Some(&menu), &topics, &resolve);
        let faq = tab.copies[1].0;
        let search = controls.search.unwrap();
        tree.node_mut(search).unwrap().text = Some("stale".into());
        tab.event(&mut tree, &controls, &config, &topics, &resolve, &click(faq));
        assert!(shown(&tree, "faq") && !shown(&tree, "faq/results") && !shown(&tree, "list"));
        let title = |tree: &UiTree| {
            tree.node(tree.find(["faq", "title"]).unwrap())
                .unwrap()
                .text
                .clone()
        };
        assert_eq!(title(&tree).as_deref(), Some("Find"));
        assert_eq!(tree.node(search).unwrap().text.as_deref(), Some(""));
        assert_eq!(tree.focused_entry(), Some(search));

        let find = |tree: &mut UiTree, tab: &mut HelpTab, query: &str| {
            tree.node_mut(search).unwrap().text = Some(query.into());
            let mut frame = UiFrame::default();
            frame.events.push(UiEvent::Submit { node: search });
            tab.views
                .input(tree, &config, &controls, &topics, &resolve, &frame);
            tab.views
                .render(tree, &config, &topics, &resolve, &UiFrame::default(), &mut Mono);
            tab.views.paint.as_ref().map(texts).unwrap_or_default()
        };
        let t = tree
            .node(tree.find(["faq", "results", "tree"]).unwrap())
            .unwrap()
            .rect[1] as f32;
        // An empty text lists every page below the topic, in order; pitch max(18, 20) + 5.
        assert_eq!(
            find(&mut tree, &mut tab, ""),
            [(t, "Alpha road".to_owned()), (t + 25.0, "Beta ROAD".to_owned())]
        );
        assert!(shown(&tree, "faq/results"));
        assert_eq!(find(&mut tree, &mut tab, "ROAD").len(), 2);
        assert_eq!(find(&mut tree, &mut tab, "alpha"), [(t, "Alpha road".to_owned())]);
        assert!(find(&mut tree, &mut tab, "absent").is_empty());
        assert_eq!(title(&tree).as_deref(), Some("None"));
        assert_eq!(find(&mut tree, &mut tab, "beta").len(), 1);
        assert_eq!(title(&tree).as_deref(), Some("Find"));

        // A double click opens the page in the `faq` page view, in place of `results`.
        let region = tree
            .node(tree.find(["faq", "results", "tree"]).unwrap())
            .unwrap()
            .rect;
        let mut double = UiFrame::default();
        double.input.cursor = Some(CursorPosition {
            x: f64::from(region[0] + 5),
            y: f64::from(region[1] + 2),
        });
        double.input.left.press = true;
        double.input.left.double = true;
        tab.views
            .input(&mut tree, &config, &controls, &topics, &resolve, &double);
        assert!(shown(&tree, "answer") && !shown(&tree, "faq/results") && !shown(&tree, "page"));
        tab.views.render(
            &mut tree,
            &config,
            &topics,
            &resolve,
            &UiFrame::default(),
            &mut Mono,
        );
        let text = tree.node(tree.find(["answer", "text"]).unwrap()).unwrap();
        assert_eq!(text.text.as_deref(), Some("Beta ROAD\nShort answer"));
        // A search while the page is open closes it and shows the new list.
        assert_eq!(find(&mut tree, &mut tab, "").len(), 2);
        assert!(!shown(&tree, "answer") && shown(&tree, "faq/results"));
        // A top-level menu with children closes the FAQ view and shows `replaces` again.
        let menu_copy = tab.copies[0].0;
        tab.event(
            &mut tree,
            &controls,
            &config,
            &topics,
            &resolve,
            &click(menu_copy),
        );
        assert!(!shown(&tree, "faq") && shown(&tree, "list"));
    }

    /// Topic 1 lists page 2, menu 7 (page 8 and menu 9, which holds page 10) and page 11.
    fn tree_topics() -> Vec<Topic<'static>> {
        vec![
            topic(1, None, "menu", "fx.menu"),
            topic(2, Some(1), "page", "fx.page"),
            topic(7, Some(1), "menu", "fx.group"),
            topic(8, Some(7), "page", "fx.inner"),
            topic(9, Some(7), "menu", "fx.deep"),
            topic(10, Some(9), "page", "fx.deepest"),
            topic(11, Some(1), "page", "fx.last"),
        ]
    }

    fn ui_controls() -> cs_ui::controls::Controls {
        cs_ui::controls::Controls::new(
            cs_ui::text::TextEngine::new(Default::default(), |_| None).unwrap(),
            Default::default(),
        )
    }

    /// The help tab shown on [tree_topics] with `layout` (no help menu): `tree_help` lists topic 1's children.
    fn tree_fixture(layout: &str) -> (UiTree, Controls, HelpTab, Vec<Topic<'static>>) {
        let layout_node = cs_formats::layout::read(layout.as_bytes()).unwrap();
        let mut tree = UiTree::new(&layout_node.root, UiScale::default());
        let profile = profile("[nqp.helper]\ntabs=[{tab='help',groups=['list']}]");
        let _ = Config::new(&profile, &mut tree);
        let controls = controls_for(&tree, layout);
        controls.hide_templates(&mut tree);
        let topics = tree_topics();
        let mut tab = HelpTab::default();
        tab.show(&mut tree, &controls, None, &topics, &resolve);
        (tree, controls, tab, topics)
    }

    /// `tree_help`'s laid-out rows with the topic each shows.
    fn laid_rows(
        tree: &UiTree,
        tab: &HelpTab,
        controls: &Controls,
    ) -> Vec<(u32, cs_ui::controls::tree::TreeRow)> {
        ui_controls()
            .tree_rows(tree, controls.tree.unwrap())
            .into_iter()
            .map(|row| {
                let topic = tab
                    .rows
                    .iter()
                    .find(|&&(id, _)| id == row.node)
                    .map(|&(_, topic)| topic);
                (topic.expect("every row is a topic entry"), row)
            })
            .collect()
    }

    fn entry(tab: &HelpTab, topic: u32) -> NodeId {
        tab.rows.iter().find(|&&(_, id)| id == topic).unwrap().0
    }

    fn expand(tree: &mut UiTree, node: NodeId) {
        if let ControlState::TreeNode(state) = &mut tree.node_mut(node).unwrap().control {
            state.expanded = true;
        }
    }

    /// The entry's button copies (control ID, hidden).
    fn entry_buttons(tree: &UiTree, node: NodeId) -> Vec<(String, bool)> {
        tree.node(node)
            .unwrap()
            .children()
            .iter()
            .filter_map(|&id| tree.node(id))
            .filter(|child| matches!(child.kind, NodeKind::Button { .. }))
            .map(|child| (child.control_id.clone(), child.hidden))
            .collect()
    }

    /// HLP-014 (Q-2086): every help and FAQ template text and picture is hidden at load, so only copies draw;
    /// the back buttons stay shown.
    #[test]
    fn hlp_014_help_and_faq_templates_are_hidden_at_load() {
        let (profile, mut tree) = fixture(TEMPLATES);
        let hidden =
            |tree: &UiTree, path: &str| tree.node(tree.find(path.split('/')).unwrap()).unwrap().hidden;
        let templates = [
            "list/txt_default",
            "page/line",
            "page/picture",
            "faq/results/line",
            "answer/line",
            "answer/picture",
        ];
        let backs = ["list/txt_back", "page/back", "answer/back"];
        assert!(templates.iter().chain(&backs).all(|path| !hidden(&tree, path)));
        let _ = Config::new(&profile, &mut tree);
        controls(&tree).hide_templates(&mut tree);
        for path in templates {
            assert!(hidden(&tree, path), "{path} is hidden at load");
        }
        for path in backs {
            assert!(!hidden(&tree, path), "{path} stays shown");
        }
    }

    /// HLP-014 (Q-2086): `tree_help`'s entries are copies of the hidden `txt_default` (its rectangle's size, font
    /// and colour); the selected entry takes 0xff7777ff.
    #[test]
    fn hlp_014_tree_help_entries_copy_the_row_template() {
        let (mut tree, controls, tab, _) = tree_fixture(LAYOUT);
        let template = controls.row.unwrap();
        assert!(tree.node(template).unwrap().hidden);
        let NodeKind::Text(spec) = tree.node(template).unwrap().kind.clone() else {
            panic!("text template")
        };
        let rows = laid_rows(&tree, &tab, &controls);
        assert_eq!(
            rows.iter().map(|(topic, _)| *topic).collect::<Vec<_>>(),
            [2, 7, 11]
        );
        for (topic, row) in &rows {
            let label = tree
                .node(row.node)
                .unwrap()
                .children()
                .iter()
                .filter_map(|&id| tree.node(id))
                .find(|child| matches!(child.kind, NodeKind::Text(_)))
                .expect("a copy of the template");
            assert!(!label.hidden);
            let NodeKind::Text(copy) = &label.kind else {
                unreachable!()
            };
            assert_eq!(copy.font, spec.font);
            assert_eq!(copy.colour, 0xff102030);
            let [l, t, r, b] = label.rect;
            assert_eq!([r - l, b - t], [180, 19], "topic {topic}");
            let title = tree_topics()
                .into_iter()
                .find(|entry| entry.id == *topic)
                .unwrap()
                .title;
            assert_eq!(label.text.as_deref(), Some(resolve(title).as_str()));
            assert_eq!(row.colour, 0xff102030);
        }
        let selected = entry(&tab, 7);
        if let ControlState::Tree(state) = &mut tree.node_mut(controls.tree.unwrap()).unwrap().control {
            state.selected = Some(selected);
        }
        let colours: Vec<_> = laid_rows(&tree, &tab, &controls)
            .into_iter()
            .map(|(topic, row)| (topic, row.colour))
            .collect();
        assert_eq!(colours, [(2, 0xff102030), (7, 0xff7777ff), (11, 0xff102030)]);
    }

    /// HLP-014 (Q-2086): an entry with children starts folded with the template's "+" button; a click on it
    /// opens it, shows "−" and lists its children 35 px right of and 26 px below it.
    #[test]
    fn hlp_014_heading_shows_plus_then_minus_and_lists_children_35_right_26_below() {
        use cs_ui::UiBehaviour;
        let (mut tree, controls, mut tab, topics) = tree_fixture(LAYOUT);
        let rows = laid_rows(&tree, &tab, &controls);
        assert_eq!(
            rows.iter().map(|(topic, _)| *topic).collect::<Vec<_>>(),
            [2, 7, 11]
        );
        let heading = &rows[1].1;
        let (button, rect) = heading.button.unwrap();
        assert_eq!(tree.node(button).unwrap().control_id, "plus");
        let mut ui = ui_controls();
        let mut frame = UiFrame::default();
        frame.input.cursor = Some(CursorPosition {
            x: f64::from(rect[0] + 5),
            y: f64::from(rect[1] + 5),
        });
        for press in [true, false] {
            frame.input.left.press = press;
            frame.input.left.release = !press;
            frame.input.left.held = press;
            ui.begin_frame(&frame.input, 0.0);
            ui.mouse(&mut tree, controls.tree.unwrap(), &frame.input, &mut frame.events);
        }
        assert!(frame.events.contains(&UiEvent::TreeExpanded {
            node: heading.node,
            expanded: true
        }));
        let profile = profile("");
        let config = Config::new(&profile, &mut tree);
        for event in &frame.events {
            tab.event(&mut tree, &controls, &config, &topics, &resolve, event);
        }
        let rows = laid_rows(&tree, &tab, &controls);
        assert_eq!(
            rows.iter().map(|(topic, _)| *topic).collect::<Vec<_>>(),
            [2, 7, 8, 9, 11]
        );
        let (button, _) = rows[1].1.button.unwrap();
        assert_eq!(tree.node(button).unwrap().control_id, "minus");
        let [hl, ht, ..] = rows[1].1.hit;
        for (topic, row) in &rows[2..4] {
            assert_eq!(row.hit[0], hl + 35, "topic {topic}");
        }
        assert_eq!(rows[2].1.hit[1], ht + 26);
        // Its own child heading starts folded too.
        assert_eq!(tree.node(rows[3].1.button.unwrap().0).unwrap().control_id, "plus");
    }

    /// HLP-014 (Q-2086): a folded entry steps max(23, the text item's height) + 3; an open one is followed 3 px
    /// below the text of the last entry shown under it.
    #[test]
    fn hlp_014_tree_help_pitch_and_gap_after_an_open_heading() {
        for (height, pitch) in [(19, 26), (30, 33)] {
            let layout = LAYOUT.replace("rect=[0,0,180,19]", &format!("rect=[0,0,180,{height}]"));
            let (mut tree, controls, tab, _) = tree_fixture(&layout);
            let top = tree.node(controls.tree.unwrap()).unwrap().rect[1];
            let tops = |tree: &UiTree| -> Vec<(u32, i32)> {
                laid_rows(tree, &tab, &controls)
                    .into_iter()
                    .map(|(topic, row)| (topic, row.hit[1] - top))
                    .collect()
            };
            assert_eq!(
                tops(&tree),
                [(2, 0), (7, pitch), (11, 2 * pitch)],
                "height {height}"
            );
            expand(&mut tree, entry(&tab, 7));
            // 9 is folded: 11 follows 3 px below its text.
            let nine = 3 * pitch;
            assert_eq!(
                tops(&tree),
                [
                    (2, 0),
                    (7, pitch),
                    (8, 2 * pitch),
                    (9, nine),
                    (11, nine + height + 3)
                ],
                "height {height}"
            );
            expand(&mut tree, entry(&tab, 9));
            // The last entry shown under 7 is 10, under the open 9.
            let ten = nine + pitch;
            assert_eq!(
                tops(&tree),
                [
                    (2, 0),
                    (7, pitch),
                    (8, 2 * pitch),
                    (9, nine),
                    (10, ten),
                    (11, ten + height + 3)
                ],
                "height {height}"
            );
        }
    }

    /// HLP-014 (Q-2086): an entry's text starts at its button's right + 3 when any entry of its own list has
    /// children, else at its left + 3; the text's rectangle starts at the button's top.
    #[test]
    fn hlp_014_tree_help_text_starts_after_the_button_or_the_item_gap() {
        let (mut tree, controls, mut tab, _) = tree_fixture(LAYOUT);
        expand(&mut tree, entry(&tab, 7));
        expand(&mut tree, entry(&tab, 9));
        let l = tree.node(controls.tree.unwrap()).unwrap().rect[0];
        let rows = laid_rows(&tree, &tab, &controls);
        let texts: Vec<_> = rows
            .iter()
            .map(|(topic, row)| (*topic, row.text[0] - l))
            .collect();
        // Q-2190: the first entry starts 3 px right of the tree. 1's list and 7's list hold headings; 9's list
        // (page 10) holds none.
        assert_eq!(texts, [(2, 29), (7, 29), (8, 64), (9, 64), (10, 76), (11, 29)]);
        for (topic, row) in &rows {
            assert_eq!(row.text[1], row.hit[1], "topic {topic}");
            if let Some((_, rect)) = row.button {
                assert_eq!(rect[1], row.text[1], "topic {topic}");
                assert_eq!(rect[2] + 3, row.text[0], "topic {topic}");
            }
        }
        // A list without headings (a search's results) starts every text at the left + 3.
        let topics = topics();
        tab.current = Some(3);
        tab.list_rows(&mut tree, &controls, &topics, &resolve, Some(""));
        let texts: Vec<_> = laid_rows(&tree, &tab, &controls)
            .into_iter()
            .map(|(topic, row)| (topic, row.text[0] - l))
            .collect();
        assert_eq!(texts, [(4, 6), (5, 6)]);
    }

    /// HLP-014 (Q-2190): an entry's text draws by its `txt_default` copy's own alignment in the copy's 19-px
    /// rectangle, which starts at the entry's text start and the button's top: a single-line middle-aligned
    /// template draws (19 − the cell) ÷ 2 px lower, rounded down; a top-aligned one at the rectangle's top.
    #[test]
    fn hlp_014_tree_help_text_draws_by_the_templates_alignment() {
        use cs_ui::text::TextMetrics;
        let (tree, controls, tab, _) = tree_fixture(LAYOUT);
        for (_, row) in laid_rows(&tree, &tab, &controls) {
            assert_eq!(row.glyphs, row.text, "top-aligned");
        }
        let layout = LAYOUT.replace(
            "colour=0xff102030\nrect=[0,0,180,19]",
            "colour=0xff102030\nsingle_line=true\nvalign='middle'\nrect=[0,0,180,19]",
        );
        assert_ne!(layout, LAYOUT);
        let (mut tree, controls, tab, _) = tree_fixture(&layout);
        expand(&mut tree, entry(&tab, 7));
        let NodeKind::Text(spec) = tree.node(controls.row.unwrap()).unwrap().kind.clone() else {
            panic!("text template")
        };
        let cell = ui_controls()
            .text_metrics()
            .measure(&spec.font, 1.0, "")
            .line_height;
        let down = ((19.0 - cell) / 2.0).floor() as i32;
        assert_ne!(down, 0, "the cell is shorter than 19 px");
        let rows = laid_rows(&tree, &tab, &controls);
        assert_eq!(rows.len(), 5);
        for (topic, row) in &rows {
            assert_eq!(row.glyphs, [row.text[0], row.text[1] + down], "topic {topic}");
            assert_eq!(row.text[1], row.hit[1], "topic {topic}");
            if let Some((_, rect)) = row.button {
                assert_eq!(rect[1], row.text[1], "topic {topic}");
            }
        }
    }

    /// HLP-014 (Q-2086): an entry without children carries the template's buttons hidden; one with children shows
    /// the button for its state.
    #[test]
    fn hlp_014_childless_entries_hide_the_expand_button() {
        let (mut tree, controls, tab, _) = tree_fixture(LAYOUT);
        expand(&mut tree, entry(&tab, 7));
        expand(&mut tree, entry(&tab, 9));
        for (topic, row) in laid_rows(&tree, &tab, &controls) {
            let buttons = entry_buttons(&tree, row.node);
            let names: Vec<_> = buttons.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(names, ["minus", "plus"], "topic {topic}");
            if [7, 9].contains(&topic) {
                assert!(buttons.iter().all(|(_, hidden)| !hidden), "topic {topic}");
                assert!(row.button.is_some(), "topic {topic}");
            } else {
                assert!(buttons.iter().all(|(_, hidden)| *hidden), "topic {topic}");
                assert!(row.button.is_none(), "topic {topic}");
            }
        }
    }
}
