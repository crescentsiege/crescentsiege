//! T-CSC-07, T-CSC-08 and the symbol and ranking controls and results in T-CSC-01.

use std::{fs, path::Path};

use cs_ui::draw::{UiDrawList, UiFilter};
use image::{ImageEncoder, ImageFormat};

use super::*;
use crate::{enter_stub_world, prepare_movement_session, stub};

const PROFILE: &str = r#"
[clans]
symbol.size = [8, 8]
symbol.pixel_format = "a1r5g5b5"
symbol.cache_max = 2
symbol.sources = [
  { button="btn_png", label_controls=["text_png"], file="crest.png" },
  { button="btn_bmp", label_controls=["text_bmp"], file="crest.bmp" },
  { button="btn_tga", label_controls=["text_tga"], file="crest.tga" },
]
symbol.nation_images = [{nation=1, control="img_left"},{nation=2, control="img_right"}]
buttons = [{control="btn_clan_point", shown_when="!me:unknown&me:top_clan|me:gm"}]

[rankings]
request_interval = 2
top_refresh = 45
top_clans = {ranking=3, emblems=[{nation=1,place=1,slot=4},{nation=2,place=1,slot=5}]}

[[rankings.windows]]
window="fixture_ranks"
ranking=2
open="hold"
action="ranking.fixture"
zones=[14]
groups=[{nation=1, group="group_left", prefix="a"},{nation=2, group="group_right", prefix="b"}]
rows=2
own_row=2
ids={place="{prefix}_place_{n}", mark="{prefix}_mark_{n}", name="{prefix}_name_{n}", clan="{prefix}_clan_{n}", score="{prefix}_score_{n}"}
score_text="clan_test.score"

[[rankings.windows]]
window="fixture_toggle"
ranking=4
open="toggle"
action="ranking.toggle"
zones=[14]
rows=1
ids={place="{prefix}_place_{n}", mark="{prefix}_mark_{n}", name="{prefix}_name_{n}", clan="{prefix}_clan_{n}", score="{prefix}_score_{n}"}

[[rankings.windows]]
window="fixture_elsewhere"
ranking=8
open="toggle"
action="ranking.elsewhere"
zones=[99]
rows=1
ids={place="{prefix}_place_{n}", mark="{prefix}_mark_{n}", name="{prefix}_name_{n}", clan="{prefix}_clan_{n}", score="{prefix}_score_{n}"}

[social]
gates.ranking=0
results=[
  {action="symbol_upload",code="name_invalid",text="clan_test.bad_symbol"},
  {action="symbol_upload",code="ok",text="clan_test.symbol_cost"},
  {action="symbol_check",code="*",text="clan_test.symbol_cost"},
]
[social.windows.clan]
search=["controls"]
ids={btn_clan_refresh="refresh", Text_ClansName="clan_label"}
[social.windows.symbol_source]
ids={btn_png="btn_authored"}
[social.windows.fixture_ranks]
search=["outer"]
ids={"group_left/a_place_0"="outer/group_left/authored_place"}
"#;

fn profile_source(profile: &str, missing_ok: bool) -> MemorySource {
    let mut source = layout_source(profile);
    let bindings_id = cs_profile::engine::controls::BINDINGS_FILE;
    let mut bindings = source.read(bindings_id, cs_profile::MAX_FILE_BYTES).unwrap();
    bindings.extend_from_slice(
        br#"
[[bind]]
action='social:symbol'
keys=['KeyY']
[[bind]]
action='ranking.fixture'
keys=['KeyJ']
[[bind]]
action='ranking.toggle'
keys=['KeyK']
[[bind]]
action='ranking.elsewhere'
keys=['KeyG']
"#,
    );
    source.insert(bindings_id, bindings);
    let mut strings = source
        .read("strings/en/clan_test.toml", cs_profile::MAX_FILE_BYTES)
        .unwrap();
    strings.extend_from_slice(
        br#"
"clan_test.score" = "[{score:int:grouped}]"
"clan_test.bad_symbol" = "Invalid crest"
"clan_test.symbol_cost" = "amount=[{amount}] cost=[{cost}]"
"#,
    );
    source.insert("strings/en/clan_test.toml", strings);
    let mut strings = source
        .read("strings/en/clans.toml", cs_profile::MAX_FILE_BYTES)
        .unwrap();
    strings.extend_from_slice(b"\n\"clans.symbol.confirm\" = \"Register crest?\"\n");
    source.insert("strings/en/clans.toml", strings);
    let mut registry: toml::Table = toml::from_str(
        std::str::from_utf8(
            &source
                .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let button = NodeKind::Button {
        mode: Default::default(),
        hit: None,
    };
    let image = NodeKind::Image {
        texture: None,
        uv: [2.0, 3.0, 4.0, 5.0],
        animated: false,
        fps: 0.0,
    };
    let group = NodeKind::Window { styles: vec![] };
    let area = NodeKind::Area {
        area_kind: layout::AreaKind::Number(0),
    };
    let label = NodeKind::Text(layout::Text {
        font: layout::Font {
            role: "ui".into(),
            size: 12.0,
            bold: false,
            italic: false,
        },
        colour: u32::MAX,
        text: None,
        line_spacing: 0,
        single_line: true,
        align: Default::default(),
        valign: Default::default(),
        shadow: false,
    });
    let column = |ids: &[(&str, NodeKind)]| {
        ids.iter()
            .enumerate()
            .map(|(i, (id, kind))| {
                let t = 3 + i as i32 * 24;
                node(id, [5, t, 95, t + 23], kind.clone(), vec![])
            })
            .collect::<Vec<_>>()
    };
    let rank_group = |name: &str, prefix: &str, l: i32| {
        let mut children = Vec::new();
        for n in 0..3 {
            for (i, kind) in ["place", "mark", "name", "clan", "score"].into_iter().enumerate() {
                let x = l + i as i32 * 30;
                let y = 3 + n * 24;
                let id = if prefix == "a" && n == 0 && kind == "place" {
                    "authored_place".into()
                } else {
                    format!("{prefix}_{kind}_{n}")
                };
                children.push(node(
                    &id,
                    [x, y, x + 29, y + 23],
                    if kind == "mark" {
                        image.clone()
                    } else {
                        label.clone()
                    },
                    vec![],
                ));
            }
        }
        node(name, [l, 0, l + 150, 130], group.clone(), children)
    };
    let mut char_controls = column(&[("area_chr", area.clone()), ("btn_cancel", button.clone())]);
    if !missing_ok {
        char_controls.push(node("btn_ok", [5, 54, 95, 76], button.clone(), vec![]));
    }
    for (name, children) in [
        (
            "symbol_source",
            column(&[
                ("btn_authored", button.clone()),
                ("btn_bmp", button.clone()),
                ("btn_tga", button.clone()),
                ("btn_cancel", button.clone()),
                ("img_left", image.clone()),
                ("img_right", image.clone()),
            ]),
        ),
        (
            "symbol_preview",
            column(&[
                ("area_crest", area),
                ("btn_ok", button.clone()),
                ("btn_cancel", button),
                ("text_png", label.clone()),
                ("text_bmp", label.clone()),
                ("text_tga", label.clone()),
            ]),
        ),
        ("symbol_preview_char", char_controls),
        (
            "fixture_ranks",
            vec![node(
                "outer",
                [0, 0, 300, 130],
                group.clone(),
                vec![
                    rank_group("group_left", "a", 0),
                    rank_group("group_right", "b", 150),
                ],
            )],
        ),
        ("fixture_toggle", vec![]),
        ("fixture_elsewhere", vec![]),
    ] {
        let path = format!("ui/clans/{name}.cslayout");
        source.insert(
            &path,
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [800, 600],
                root: node(name, [0, 0, 310, 160], group.clone(), children),
            })
            .unwrap(),
        );
        registry.insert(
            name.into(),
            toml::from_str::<toml::Table>(&format!("layout={path:?}"))
                .unwrap()
                .into(),
        );
    }
    source.insert(
        registry::ASSET_ID,
        toml::to_string(&registry).unwrap().into_bytes(),
    );
    source
}

fn session(
    script: WorldScript,
    source: &MemorySource,
    path: &Path,
) -> (FrontRuntime, FrameLoop, WorldRecording) {
    let (mut front, mut clock, recording) =
        prepare_movement_session(stub(script, ""), source, "0.05", tables);
    front.install_symbol_directories(&path.join("settings"), &path.join("cache"));
    enter_stub_world(&mut front, &mut clock);
    (front, clock, recording)
}

/// Runs frames, each after the symbol file jobs queued before it have run (they answer a frame later at the soonest).
fn framed(front: &mut FrontRuntime, clock: &mut FrameLoop, count: usize) {
    for _ in 0..count {
        front.wait_symbol_jobs();
        clock.run(front);
    }
}

/// [`framed`] until `ready`, at most 200 frames.
fn framed_until(front: &mut FrontRuntime, clock: &mut FrameLoop, ready: impl Fn(&FrontRuntime) -> bool) {
    for _ in 0..200 {
        front.wait_symbol_jobs();
        if ready(front) {
            return;
        }
        clock.run(front);
    }
    front.wait_symbol_jobs();
    assert!(ready(front), "condition not reached");
}

fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .unwrap();
    bytes
}

fn bmp(size: u8) -> Vec<u8> {
    let size = u32::from(size);
    let len = 54 + size * size * 4;
    let mut bmp = b"BM".to_vec();
    for field in [len, 0, 54, 40, size, size] {
        bmp.extend_from_slice(&field.to_le_bytes());
    }
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&32u16.to_le_bytes());
    bmp.extend_from_slice(&[0; 24]);
    bmp.extend([20, 40, 84, 200].repeat((size * size) as usize));
    bmp
}

fn tga(size: u8) -> Vec<u8> {
    // A top-origin RLE packet in BGR order.
    let mut tga = vec![0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, size, 0, size, 0, 24, 32];
    tga.extend([0x80 | (size * size - 1), 20, 40, 84]);
    tga
}

fn receive_symbol(clan: u32, version: u16) -> Reply {
    Reply::ClanSymbol {
        clan,
        version,
        width: 8,
        height: 8,
        pixels: if version == 0 {
            vec![]
        } else {
            [82, 41, 16, 255].repeat(64)
        },
    }
}

fn own_symbol(version: u16) -> Reply {
    let mut message = clan(2, 2, 0, false, "");
    if let Reply::ClanInfo { clan: Some(clan), .. } = &mut message {
        clan.symbol = version;
    }
    message
}

fn pressed(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode) {
    key(front, code, true);
    clock.run(front);
    key(front, code, false);
    clock.run(front);
}

fn symbol_requests(recording: &WorldRecording) -> Vec<Request> {
    requests(recording)
        .into_iter()
        .filter(|request| {
            matches!(
                request,
                Request::SymbolCheck {} | Request::SymbolRequest { .. } | Request::SymbolUpload { .. }
            )
        })
        .collect()
}

#[test]
fn t_csc_084_character_preview_aligns_the_symbol_to_the_centered_plate_name() {
    use cs_ui::text::TextMetrics;
    let profile = PROFILE.replace(
        "[clans]",
        "[clans]
symbol.draw_size=[18,14]
symbol.preview_name_y=11
symbol.preview_gap=5",
    );
    let source = profile_source(&profile, false);
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("settings/symbols");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("crest.png"), png(8, 8, &[84, 40, 20, 200].repeat(64))).unwrap();
    let (mut front, mut clock, _) = session(WorldScript::new(OWN).at(0, own_symbol(0)), &source, temp.path());
    pressed(&mut front, &mut clock, KeyCode::KeyY);
    click(&mut front, &mut clock, "symbol_source", "btn_png");
    framed(&mut front, &mut clock, 1);
    click(&mut front, &mut clock, "symbol_preview", "btn_ok");
    let line = front
        .world_labels(plate_view(), |_| None)
        .into_iter()
        .find(|plate| plate.entity == OWN)
        .unwrap()
        .lines
        .remove(0);
    let font = layout::Font {
        role: line.style.role,
        size: line.style.size,
        bold: line.style.bold,
        italic: false,
    };
    let scale = front.ui.windows.scale().factor() as f32;
    let metrics = front.controls.text_metrics().measure(&font, scale, &line.text);
    let [l, t, r, b] = ui_node(&front, "symbol_preview_char", "area_chr")
        .rect
        .map(|value| value as f32);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let [character, symbol] = ["@symbol-preview-character", "@symbol-preview"].map(|id| {
        draw.quads
            .iter()
            .find(|quad| quad.texture.asset_id() == Some(id))
            .unwrap()
            .rect
    });
    assert_eq!(character, [l, t, r, b]);
    let name_x = l + ((r - l) / 2.0).floor() - (metrics.width / 2.0).floor();
    let name_y = t - (metrics.line_height / 2.0).floor() + 11.0 * scale;
    assert_eq!(
        symbol,
        [
            name_x - 23.0 * scale,
            name_y,
            name_x - 5.0 * scale,
            name_y + 14.0 * scale
        ]
    );
}

// CSC-084, LAY-002, Q-1646: the character window's model shows exactly over `area_chr`, at that area's place in the
// layout's drawing order: a layout image before the area draws under it, one after the area draws over it, and the
// crest beside the name still draws after every layout control.
#[test]
fn t_csc_084_character_model_keeps_its_area_and_place_in_the_drawing_order() {
    const BACK: &str = "texture/fixture-symbol-back.ktx2";
    const FRAME: &str = "texture/fixture-symbol-frame.ktx2";
    let mut source = profile_source(PROFILE, false);
    let path = "ui/clans/symbol_preview_char.cslayout";
    let mut window = layout::read(&source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    let image = |id: &str, rect, texture: &str| {
        let kind = NodeKind::Image {
            texture: Some(texture.into()),
            uv: [0.0, 0.0, 1.0, 1.0],
            animated: false,
            fps: 0.0,
        };
        node(id, rect, kind, vec![])
    };
    let at = window
        .root
        .children
        .iter()
        .position(|child| child.id == "area_chr")
        .unwrap();
    window
        .root
        .children
        .insert(at + 1, image("img_frame", [0, 0, 60, 20], FRAME));
    window
        .root
        .children
        .insert(at, image("img_back", [0, 0, 310, 160], BACK));
    source.insert(path, layout::write(&window).unwrap());
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("settings/symbols");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("crest.png"), png(8, 8, &[84, 40, 20, 200].repeat(64))).unwrap();
    let (mut front, mut clock, _) = session(WorldScript::new(OWN).at(0, own_symbol(0)), &source, temp.path());
    pressed(&mut front, &mut clock, KeyCode::KeyY);
    click(&mut front, &mut clock, "symbol_source", "btn_png");
    framed(&mut front, &mut clock, 1);
    click(&mut front, &mut clock, "symbol_preview", "btn_ok");
    assert!(visible(&front, "symbol_preview_char"));
    let area = ui_node(&front, "symbol_preview_char", "area_chr").rect;
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let index = |asset: &str| {
        let found: Vec<_> = (0..draw.quads.len())
            .filter(|&index| draw.quads[index].texture.asset_id() == Some(asset))
            .collect();
        let [index] = found[..] else {
            panic!("one {asset} quad, not {found:?}");
        };
        index
    };
    let model = index("@symbol-preview-character");
    // The model is shown whole over its area and nowhere else.
    assert_eq!(draw.quads[model].rect, area.map(|n| n as f32));
    assert_eq!(draw.quads[model].uv, [0.0, 0.0, 1.0, 1.0]);
    assert!(index(BACK) < model);
    assert!(model < index(FRAME));
    assert!(index(FRAME) < index("@symbol-preview"));
}

#[test]
fn t_csc_07_register_png_bmp_tga_and_cache_uploaded_pixels() {
    for (button, label, file, good, bad) in [
        (
            "btn_png",
            "text_png",
            "crest.png",
            png(8, 8, &[84, 40, 20, 200].repeat(64)),
            png(7, 7, &[84, 40, 20, 200].repeat(49)),
        ),
        ("btn_bmp", "text_bmp", "crest.bmp", bmp(8), bmp(7)),
        ("btn_tga", "text_tga", "crest.tga", tga(8), tga(7)),
    ] {
        let source = profile_source(PROFILE, false);
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("settings/symbols");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(file), bad).unwrap();
        let expected = [82, 41, 16, 255].repeat(64);
        let upload = Request::SymbolUpload {
            width: 8,
            height: 8,
            pixels: expected.clone(),
        };
        let script = WorldScript::new(OWN)
            .at(0, own_symbol(0))
            .on_send(
                Request::SymbolCheck {},
                [(
                    3,
                    Reply::SymbolAllowed {
                        code: SocialCode::Ok,
                        version: 0,
                        cost: 75,
                    },
                )],
            )
            .on_send(
                upload.clone(),
                [
                    (0, own_symbol(1)),
                    (5, result(SocialAction::SymbolUpload, SocialCode::Ok, Some(0))),
                ],
            );
        let (mut front, mut clock, recording) = session(script, &source, temp.path());
        pressed(&mut front, &mut clock, KeyCode::KeyY);
        assert!(visible(&front, "symbol_source"));
        assert!(!ui_node(&front, "symbol_source", "img_left").hidden);
        assert!(ui_node(&front, "symbol_source", "img_right").hidden);
        click(&mut front, &mut clock, "symbol_source", button);
        framed(&mut front, &mut clock, 1);
        assert!(!visible(&front, "symbol_preview"));
        assert!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == "Invalid crest")
        );
        fs::write(folder.join(file), good).unwrap();
        click(&mut front, &mut clock, "symbol_source", button);
        framed(&mut front, &mut clock, 1);
        assert!(visible(&front, "symbol_preview"));
        for control in ["text_png", "text_bmp", "text_tga"] {
            assert_eq!(
                ui_node(&front, "symbol_preview", control).hidden,
                control != label
            );
        }
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        assert!(
            draw.quads
                .iter()
                .any(|quad| quad.texture.asset_id() == Some("@symbol-preview")
                    && quad.filter == UiFilter::Point)
        );
        click(&mut front, &mut clock, "symbol_preview", "btn_ok");
        assert!(visible(&front, "symbol_preview_char"));
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        assert!(
            draw.quads
                .iter()
                .any(|quad| quad.texture.asset_id() == Some("@symbol-preview-character"))
        );
        click(&mut front, &mut clock, "symbol_preview_char", "btn_ok");
        assert_eq!(
            box_text(&front, "clans.symbol.confirm").as_deref(),
            Some("Register crest?")
        );
        assert!(symbol_requests(&recording).is_empty());
        answer(&mut front, &mut clock, "clans.symbol.confirm", BoxAnswer::Yes);
        framed(&mut front, &mut clock, 20);
        assert_eq!(symbol_requests(&recording), [Request::SymbolCheck {}, upload]);
        front.wait_symbol_jobs();
        let file = temp.path().join("cache/symbols/1/7_1.png");
        assert_eq!(
            image::load_from_memory_with_format(&fs::read(file).unwrap(), ImageFormat::Png)
                .unwrap()
                .into_rgba8()
                .into_raw(),
            expected
        );
        assert!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == "amount=[0] cost=[75]")
        );
    }
}

#[test]
fn t_csc_07_cache_lru_corruption_wrap_clear_batch_and_retry() {
    let source = profile_source(PROFILE, false);
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("cache/symbols/1");
    fs::create_dir_all(&folder).unwrap();
    let pixels = png(8, 8, &[1, 2, 3, 4].repeat(64));
    fs::write(folder.join("7_65535.png"), &pixels).unwrap();
    fs::write(folder.join("100_1.png"), b"bad PNG").unwrap();
    let initial: Vec<_> = (100..132).collect();
    let next: Vec<_> = (132..135).collect();
    let row = |clan| RankEntry {
        place: clan - 99,
        nation: 1,
        name: "Fixture".into(),
        clan: Some(RankClan {
            id: clan,
            name: "Clan".into(),
            symbol: 1,
        }),
        score: 1,
        change: 0,
    };
    let script = WorldScript::new(OWN)
        .at(0, own_symbol(u16::MAX))
        .at(
            0,
            Reply::RankingPage {
                ranking: 4,
                page: 0,
                pages: 1,
                computed: 1,
                entries: (100..135).map(row).collect(),
                own: None,
            },
        )
        .on_send(
            Request::SymbolRequest {
                clans: initial.clone(),
            },
            (100..131).map(|id| (0, receive_symbol(id, 1))),
        )
        .on_send(
            Request::SymbolRequest { clans: next.clone() },
            (132..135).map(|id| (0, receive_symbol(id, 1))),
        )
        .at(90, own_symbol(1))
        .on_send(
            Request::SymbolRequest { clans: vec![7] },
            [(0, receive_symbol(7, 1)), (90, receive_symbol(7, 0))],
        )
        .at(250, own_symbol(1))
        .on_send(
            Request::SymbolRequest { clans: vec![7] },
            [(0, receive_symbol(7, 1))],
        );
    let (mut front, mut clock, recording) = session(script, &source, temp.path());
    framed(&mut front, &mut clock, 75);
    front.wait_symbol_jobs();
    assert!(!folder.join("7_65535.png").exists());
    assert!(!folder.join("100_1.png").exists());
    assert!(fs::read_dir(&folder).unwrap().count() <= 2);
    let found = |recording: &WorldRecording| {
        recording
            .requests()
            .into_iter()
            .filter_map(|entry| {
                if let WorldRequest::M11(Request::SymbolRequest { clans }) = entry.request {
                    Some((entry.tick, clans))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    let sent = found(&recording);
    assert_eq!(sent[0].1, initial);
    assert_eq!(sent[1].1, next);
    assert!(sent[1].0 >= sent[0].0 + 30);
    assert!(folder.join("7_1.png").exists());
    framed_until(&mut front, &mut clock, |_| !folder.join("7_1.png").exists());
    framed_until(&mut front, &mut clock, |_| folder.join("7_1.png").exists());
    assert_eq!(found(&recording).iter().filter(|(_, ids)| ids == &[7]).count(), 2);
    framed(&mut front, &mut clock, 3700);
    let sent = found(&recording);
    let retry: Vec<_> = sent
        .iter()
        .filter(|(_, ids)| ids == &[131])
        .map(|(tick, _)| *tick)
        .collect();
    assert_eq!(retry.len(), 5);
    assert!(retry[0] >= sent[0].0 + 900);
    assert!(retry.windows(2).all(|pair| pair[1] >= pair[0] + 900));
}

// MAP-210 (Q-2281), INP-078, CSC-083: walking closes a `hide_on_move` `symbol_source` and leaves nothing waiting:
// the next symbol command opens it again.
#[test]
fn map_210_q2281_walking_closes_the_symbol_source_and_it_opens_again() {
    let mut source = profile_source(PROFILE, false);
    let mut bindings = source
        .read(cs_profile::engine::controls::BINDINGS_FILE, 32768)
        .unwrap_or_default();
    bindings.extend_from_slice(b"\n[[bind]]\naction='move_forward'\nkeys=['KeyW']\n");
    source.insert(cs_profile::engine::controls::BINDINGS_FILE, bindings);
    let temp = tempfile::tempdir().unwrap();
    let script = WorldScript::new(OWN).at(0, own_symbol(0));
    let (mut front, mut clock, recording) = session(script, &source, temp.path());
    {
        let ui = &mut front.ui.windows;
        let id = ui.named_window("symbol_source").unwrap();
        ui.add_layout_style(id, cs_formats::layout::WindowStyle::HideOnMove);
    }
    pressed(&mut front, &mut clock, KeyCode::KeyY);
    framed_until(&mut front, &mut clock, |front| visible(front, "symbol_source"));
    let position = front.world_player().unwrap().position;
    for down in [true, false] {
        key(&mut front, KeyCode::KeyW, down);
        crate::step_player(&mut front, &mut clock);
    }
    framed(&mut front, &mut clock, 1);
    assert_ne!(
        front.world_player().unwrap().position,
        position,
        "the player walked"
    );
    assert!(!visible(&front, "symbol_source"), "walking closes the window");
    pressed(&mut front, &mut clock, KeyCode::KeyY);
    framed_until(&mut front, &mut clock, |front| visible(front, "symbol_source"));
    assert!(
        symbol_requests(&recording).is_empty(),
        "nothing was sent or left waiting"
    );
}

fn ranking(id: u8, entries: Vec<RankEntry>, own: Option<OwnRank>) -> Reply {
    Reply::RankingPage {
        ranking: id,
        page: 0,
        pages: 1,
        computed: 33,
        entries,
        own,
    }
}

fn ask(id: u8) -> Request {
    Request::RankingRequest {
        ranking: id,
        nation: 0,
        page: 0,
    }
}

#[test]
fn t_csc_08_hold_toggle_reuse_top_clans_and_shared_marks() {
    let source = profile_source(PROFILE, false);
    let temp = tempfile::tempdir().unwrap();
    let a = RankEntry {
        place: 1,
        nation: 1,
        name: "Sailor".into(),
        clan: Some(RankClan {
            id: 7,
            name: "Harbor".into(),
            symbol: 1,
        }),
        score: -1234,
        change: 0,
    };
    let b = RankEntry {
        nation: 2,
        name: "Scout".into(),
        clan: None,
        score: 0,
        ..a.clone()
    };
    let script = WorldScript::new(OWN)
        .at(0, own_symbol(1))
        .on_send(
            Request::SymbolRequest { clans: vec![7] },
            [(0, receive_symbol(7, 1))],
        )
        .on_send(ask(3), [(0, ranking(3, vec![a.clone(), b.clone()], None))])
        .on_send(
            ask(2),
            [(
                6,
                ranking(
                    2,
                    vec![a, b],
                    Some(OwnRank {
                        place: 5,
                        score: 8500,
                        change: 0,
                    }),
                ),
            )],
        )
        .on_send(ask(4), [(0, ranking(4, vec![], None))])
        .on_send(ask(3), [(0, ranking(3, vec![], None))])
        .on_send(ask(2), [(0, ranking(2, vec![], None))]);
    let (mut front, mut clock, recording) = session(script, &source, temp.path());
    let showing = |front: &FrontRuntime| {
        front
            .ui
            .windows
            .window(window(front, "fixture_ranks"))
            .unwrap()
            .visible()
    };
    let top = |front: &FrontRuntime| {
        front
            .top_clan_emblems()
            .into_iter()
            .map(|(slot, emblem)| (slot.get(), emblem))
            .collect::<Vec<_>>()
    };
    framed(&mut front, &mut clock, 4);
    pressed(&mut front, &mut clock, KeyCode::KeyK);
    assert!(!requests(&recording).contains(&ask(4)));
    framed(&mut front, &mut clock, 38);
    assert_eq!(
        top(&front),
        [
            (4, cs_world::zone::Emblem::Texture("@social-symbol-7".into())),
            (5, cs_world::zone::Emblem::Hidden),
        ]
    );
    pressed(&mut front, &mut clock, KeyCode::KeyG);
    assert!(!requests(&recording).contains(&ask(8)));
    key(&mut front, KeyCode::KeyJ, true);
    clock.run(&mut front);
    assert!(!showing(&front));
    framed(&mut front, &mut clock, 10);
    assert!(showing(&front));
    assert_ne!(front.ui.windows.focused(), Some(window(&front, "fixture_ranks")));
    let field = |front: &FrontRuntime, name: &str| text(front, "fixture_ranks", name).to_owned();
    assert_eq!(field(&front, "group_left/a_place_0"), "1");
    assert_eq!(field(&front, "group_left/a_score_0"), "[-1,234]");
    assert_eq!(field(&front, "group_right/b_name_0"), "Scout");
    assert_eq!(field(&front, "group_right/b_clan_0"), "");
    assert_eq!(field(&front, "group_left/a_name_2"), "Test Player");
    assert_eq!(field(&front, "group_left/a_score_2"), "[8,500]");
    assert!(ui_node(&front, "fixture_ranks", "group_right/b_name_2").hidden);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    assert_eq!(
        draw.quads
            .iter()
            .filter(|quad| quad.texture.asset_id() == Some("@social-symbol-7"))
            .count(),
        2
    );
    key(&mut front, KeyCode::KeyJ, false);
    clock.run(&mut front);
    assert!(!showing(&front));
    key(&mut front, KeyCode::KeyJ, true);
    clock.run(&mut front);
    assert!(showing(&front));
    assert_eq!(
        requests(&recording)
            .iter()
            .filter(|request| **request == ask(2))
            .count(),
        1
    );
    key(&mut front, KeyCode::KeyJ, false);
    framed(&mut front, &mut clock, 45);
    pressed(&mut front, &mut clock, KeyCode::KeyK);
    let toggle = window(&front, "fixture_toggle");
    assert!(front.ui.windows.window(toggle).unwrap().visible());
    pressed(&mut front, &mut clock, KeyCode::KeyK);
    assert!(!front.ui.windows.window(toggle).unwrap().visible());
    open_page(&mut front, &mut clock);
    assert!(!ui_node(&front, "clan", "btn_clan_point").hidden);
    framed(&mut front, &mut clock, 1240);
    assert_eq!(
        top(&front),
        [
            (4, cs_world::zone::Emblem::Hidden),
            (5, cs_world::zone::Emblem::Hidden)
        ]
    );
    assert!(ui_node(&front, "clan", "btn_clan_point").hidden);
    key(&mut front, KeyCode::KeyJ, true);
    framed(&mut front, &mut clock, 4);
    assert!(showing(&front));
    for field_name in ["a_place_2", "a_score_2", "a_clan_0", "a_name_0"] {
        assert_eq!(field(&front, &format!("group_left/{field_name}")), "");
    }
    assert_eq!(field(&front, "group_left/a_name_2"), "Test Player");
}

#[test]
fn t_csc_01_symbol_missing_confirm_is_inert_and_source_config_is_checked() {
    let source = profile_source(PROFILE, true);
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("settings/symbols");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("crest.png"), png(8, 8, &[1, 2, 3, 4].repeat(64))).unwrap();
    let (mut front, mut clock, recording) =
        session(WorldScript::new(OWN).at(0, own_symbol(0)), &source, temp.path());
    assert!(
        front
            .hud()
            .unwrap()
            .missing_bindings()
            .any(|(asset, control)| asset.ends_with("symbol_preview_char.cslayout") && control == "btn_ok")
    );
    pressed(&mut front, &mut clock, KeyCode::KeyY);
    click(&mut front, &mut clock, "symbol_source", "btn_png");
    framed(&mut front, &mut clock, 1);
    click(&mut front, &mut clock, "symbol_preview", "btn_ok");
    assert!(visible(&front, "symbol_preview_char"));
    pressed(&mut front, &mut clock, KeyCode::Enter);
    assert!(symbol_requests(&recording).is_empty());
    assert!(box_text(&front, "clans.symbol.confirm").is_none());

    let validate = |social: &str| {
        let source = profile_source(social, false);
        let schema = cs_profile::engine::profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        cs_engine::assets::load_item_profile(&source, &schema, &tables).is_err()
    };
    assert!(validate(&PROFILE.replace("symbol.cache_max", "symbol.unknown")));
    assert!(validate(
        &PROFILE.replace("symbol.cache_max = 2", "symbol.cache_max = 65537")
    ));
    assert!(validate(&PROFILE.replace("rows=2", "rows=51")));
}
