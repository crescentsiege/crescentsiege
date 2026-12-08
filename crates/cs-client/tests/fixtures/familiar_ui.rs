use std::fmt::Write;

use cs_formats::layout::registry;
use cs_profile::{MAX_FILE_BYTES, MemorySource, ProfileSource, engine::controls::BINDINGS_FILE};

pub const BALLOON_TEXTURE: &str = "ui/fixture-balloon.ktx2";

pub fn layouts(source: &mut MemorySource, feed_text: bool) {
    source.insert(BALLOON_TEXTURE, solid_texture());
    source.insert(
        "profile/ui/companions.toml",
        r#"
[fam.window]
page_offset = [0, 30]
[fam.vitals]
satiety = '{cur}/{max}'
[fam.windows.familiar_vitals.ids]
txt_name = 'pet_label'
[fam.stance_lines]
loot = { text = 'fam.stance_lines.guard', colour = 0xff123456 }
"#,
    );
    source.insert(
        BINDINGS_FILE,
        r#"
[[bind]]
action='window:familiar'
keys=['KeyF']
[[bind]]
action='familiar_bar:1'
keys=['KeyV']
[[bind]]
action='hud.chat_focus'
keys=['Enter']
"#,
    );
    let mut registry = String::from_utf8(source.read(registry::ASSET_ID, MAX_FILE_BYTES).unwrap()).unwrap();
    for (window, place, controls) in [
        (
            "familiar",
            "[260,180]",
            "btn_state btn_items btn_skills btn_state_active btn_items_active btn_skills_active btn_close",
        ),
        (
            "familiar_state",
            "[260,210]",
            "txt_name txt_level txt_hp txt_mp txt_progress txt_satiety txt_attack txt_defence txt_resist_0 txt_resist_1 bar_hp bar_mp bar_progress bar_satiety img_familiar",
        ),
        (
            "familiar_items",
            "[260,210]",
            "area_bag_0 area_bag_1 area_feed area_place_0 txt_count_0 txt_count_1 group_feed_confirm",
        ),
        (
            "familiar_skills",
            "[260,210]",
            "btn_prev btn_next txt_name txt_info txt_mp txt_level txt_auto txt_item area_skill_0 area_skill_1 area_skill_2",
        ),
        ("familiar_bar", "[260,510]", "group_layout_0 group_layout_1"),
        ("quest_popup", "[0,0]", "txt_talk"),
        (
            "familiar_vitals",
            "[560,110]",
            "pet_label txt_level txt_hp txt_mp txt_satiety bar_hp bar_mp bar_progress bar_satiety area_statuses",
        ),
        (
            "familiar_balloon",
            "[0,0]",
            "img_top img_middle img_bottom img_emoticon txt_text",
        ),
        ("npc_menu", "'centre'", "btn_care"),
        (
            "familiar_service",
            "'centre'",
            "a_slot_0 a_slot_1 a_slot_2 a_slot_3 input_cell helper_cell result_cell edit_name str_label btn_ok btn_cancel btn_close text_gold txt_final_name img_final_0 img_final_1 text_prompt",
        ),
        (
            "companion_commands",
            "[20,210]",
            "txt_name txt_level txt_hp txt_mp txt_progress txt_message list_commands btn_close img_nation_0 img_nation_1",
        ),
    ] {
        let asset = format!("ui/test-{window}.cslayout");
        let place = if place.starts_with('[') {
            format!("{{anchor={{edge='top-left',offset={place}}}}}")
        } else {
            place.into()
        };
        writeln!(
            &mut registry,
            "[{window}]
layout='{asset}'
place={place}"
        )
        .unwrap();
        if window == "familiar_balloon" {
            registry.push_str("template=true\n");
        }
        if window == "familiar_bar" {
            registry.push_str("save_position=true\n");
        }
        let mut document = String::from(
            "format=1\ndesign_size=[800,600]\n[root]
id='root'
kind='window'
rect=[0,0,245,160]
",
        );
        if window == "familiar" {
            document = document.replace("245,160", "245,28");
            document.push_str("drag=[0,21,245,28]\n");
        } else if window == "familiar_balloon" {
            document = document.replace("245,160", "245,55");
        } else if window == "familiar_bar" {
            document = document.replace("245,160", "245,45");
            document.push_str("drag=[140,0,245,20]\n");
        }
        for (index, name) in controls.split_whitespace().enumerate() {
            let x = index % 4 * 58;
            let y = index / 4 * 22;
            let rect = if name == "group_feed_confirm" {
                [0, 55, 245, 155]
            } else if name.starts_with("group_layout_") {
                [0, 0, 245, 45]
            } else if window == "familiar" {
                [index * 34, 0, index * 34 + 33, 20]
            } else if name == "list_commands" {
                [0, 70, 180, 150]
            } else if name == "txt_talk" {
                [0, 0, 245, 40]
            } else if window == "familiar_balloon" {
                match name {
                    "img_top" => [0, 0, 245, 20],
                    "img_middle" => [0, 20, 245, 45],
                    "img_bottom" => [0, 45, 245, 55],
                    "img_emoticon" => [5, 25, 21, 41],
                    _ => [26, 20, 241, 43],
                }
            } else {
                [x, y, x + 54, y + 20]
            };
            node(&mut document, "root.children", name, rect);
            if window == "familiar_balloon" && matches!(name, "img_top" | "img_middle" | "img_bottom") {
                writeln!(document, "texture='{BALLOON_TEXTURE}'").unwrap();
            }
            if name == "group_feed_confirm" {
                if feed_text {
                    node(
                        &mut document,
                        "root.children.children",
                        "text_msg",
                        [0, 56, 230, 77],
                    );
                    document.push_str(
                        "text={literal='Give food?'}
",
                    );
                }
                node(
                    &mut document,
                    "root.children.children",
                    "btn_ok",
                    [0, 84, 50, 110],
                );
                node(
                    &mut document,
                    "root.children.children",
                    "btn_cancel",
                    [55, 84, 105, 110],
                );
            } else if name.starts_with("group_layout_") {
                for stance in ["assist", "protect", "loot"] {
                    node(
                        &mut document,
                        "root.children.children",
                        &format!("btn_stance_{stance}"),
                        [0, 0, 40, 20],
                    );
                }
                node(
                    &mut document,
                    "root.children.children",
                    "btn_attack",
                    [50, 0, 90, 20],
                );
                node(
                    &mut document,
                    "root.children.children",
                    "btn_layout",
                    [100, 0, 135, 20],
                );
                for slot in 0..8 {
                    let x = slot * 30;
                    node(
                        &mut document,
                        "root.children.children",
                        &format!("area_slot_{slot}"),
                        [x, 24, x + 29, 44],
                    );
                    node(
                        &mut document,
                        "root.children.children",
                        &format!("txt_count_{slot}"),
                        [x, 29, x + 29, 44],
                    );
                }
            }
        }
        source.insert(asset, document);
    }
    source.insert(registry::ASSET_ID, registry);
}

pub fn solid_texture() -> Vec<u8> {
    use cs_formats::texture::{
        self, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    };
    texture::write(&WriteTexture {
        info: TextureInfo {
            width: 1,
            height: 1,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: Default::default(),
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Default::default(),
        },
        supercompression: Supercompression::None,
        levels: &[&[0, 0, 0, 255]],
        global_data: &[],
    })
    .unwrap()
}

fn node(document: &mut String, path: &str, name: &str, rect: [usize; 4]) {
    let kind = if name.starts_with("btn_") {
        "kind='button'"
    } else if name.starts_with("group_") {
        "kind='window'"
    } else if name.starts_with("img_") {
        "kind='image'"
    } else if name.starts_with("bar_") {
        "kind='progress'"
    } else if name.starts_with("edit_") {
        "kind='entry'
font={role='ui',size=12}"
    } else if name.starts_with("list_") {
        "kind='list'
font={role='ui',size=12}"
    } else if name.starts_with("area_") || name.starts_with("a_slot_") || name.ends_with("_cell") {
        "kind='area'
area_kind='group'"
    } else {
        "kind='text'
font={role='ui',size=12}"
    };
    writeln!(
        document,
        "[[{path}]]
id='{name}'
rect={rect:?}
{kind}"
    )
    .unwrap();
}

pub const AREAS: &str = "
[[row]]
id=0
key='worn'
kind='worn'
[[row]]
id=1
key='bag'
kind='bag'
size=2
[[row]]
id=5
key='places'
kind='companion'
size=1
place_accept=['number = 612']
";
