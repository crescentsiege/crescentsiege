//! The letter windows through a scripted world session and real input: the item counts over their icons, the delete
//! tab's boxes, the letter search and the send page's hint (CSC-132 to CSC-135, UIS-065).

use cs_client::front::FrontRuntime;
use cs_engine::frame::FrameLoop;
use cs_formats::layout::{self, Entry, LayoutNode, NodeKind};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, NamedKey, PhysicalKey,
};
use cs_profile::{MemorySource, ProfileSource};
use cs_ui::{
    controls::ControlState,
    message_box::{BoxControls, BoxRequest, BoxStyle},
    tree::ButtonVisual,
};

use super::social_ui::{
    SENT, area, button, click, click_at, control, entry, field, key, node, pane, point, requests, shown,
    source, type_enter, type_keys, write,
};
use super::{ItemInst, LetterHead, LetterItem, LetterKind, M11, OWN, Reply, WorldScript};
use crate::{Recording, movement_session_from};

/// The missing-icon picture every letter item shows.
const ICON: &str = "icons/fixture-letter-item.ktx2";
const MAIL: &str = "mail";
const READ: &str = "mail_read";
const BODY: &str = "group_mailsend/edit_text";
const HINT: &str = "group_mailsend/str_warning";
/// The hint's colour, which no other text of the fixture has.
const HINT_COLOUR: u32 = 0xff4f_4f4f;

/// A received line, as a converted layout has it: the line's area under the whole line first, the icon's area with
/// the item count on it, and the texts beside the icon.
fn line(id: &str, top: i32) -> LayoutNode {
    pane(
        id,
        [0, top, 200, top + 40],
        vec![
            area("area_mail", [0, 0, 200, 40]),
            area("area_item", [2, 2, 34, 34]),
            field("str_subject", 40, 0, 80),
            field("str_sendretext", 120, 0, 75),
            field("str_date", 40, 19, 100),
            field("str_eliminateday", 145, 19, 50),
            field("str_count", 4, 14, 28),
        ],
    )
}

/// A delete-tab line: the line's area first, then the box on it.
fn remove_line(id: &str, top: i32) -> LayoutNode {
    pane(
        id,
        [0, top, 200, top + 40],
        vec![
            area("area_remove_mail", [0, 0, 200, 40]),
            button("btn_check", 4, 10),
            field("str_remove_subject", 40, 0, 80),
            field("str_remove_sender", 120, 0, 75),
            field("str_remove_date", 40, 19, 100),
            field("str_eliminateday", 145, 19, 50),
        ],
    )
}

/// The social fixture with two lines a page, the search, the counts on their icons and a font that draws glyphs.
fn letters_source() -> MemorySource {
    let mut source = source();
    let social = source
        .read("profile/social.toml", cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let social = String::from_utf8(social).unwrap();
    assert!(social.contains("[mail]\npage_size = 1\n"));
    source.insert(
        "profile/social.toml",
        social.replace("[mail]\npage_size = 1\n", "[mail]\npage_size = 2\n"),
    );
    source.insert(ICON, Vec::new());
    source.insert(
        "profile/ui/items.toml",
        format!("[iwn]\nicon_missing = '{ICON}'\n"),
    );
    source.insert(
        "strings/en/items.toml",
        "items.cannot_equip = 'Cannot equip'\nitems.destroy_confirm = 'Destroy?'\n[items.count]\nquantity = 'Quantity'",
    );
    source.insert(
        "fonts/fixture.ttf",
        include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
    );
    let received = pane(
        "group_receive_item",
        [0, 25, 200, 190],
        vec![
            line("group_mail00", 0),
            line("group_mail01", 40),
            field("str_mailcount", 0, 84, 60),
            field("str_page", 65, 84, 70),
            button("btn_pre", 136, 84),
            button("btn_next", 168, 84),
            entry("edit_search", 106),
            button("btn_search", 150, 106),
            button("btn_remove_item", 32, 130),
            button("btn_mailsend", 64, 130),
            button("btn_close", 96, 130),
        ],
    );
    let delete = pane(
        "group_remove_item",
        [0, 25, 200, 190],
        vec![
            remove_line("group_remove_mail00", 0),
            remove_line("group_remove_mail01", 40),
            button("btn_remove_check_all", 0, 84),
            button("btn_remove_delete", 33, 84),
            field("str_remove_page", 66, 84, 60),
            button("btn_remove_pre", 136, 84),
            button("btn_remove_next", 168, 84),
            button("btn_receive_item", 0, 130),
            button("btn_mailsend", 64, 130),
            button("btn_remove_close", 96, 130),
        ],
    );
    let send = pane(
        "group_mailsend",
        [0, 25, 200, 190],
        vec![
            entry("edit_receivername", 0),
            entry("edit_subject", 22),
            entry("edit_text", 44),
            area("area_item", [150, 0, 182, 32]),
            field("str_count", 152, 12, 28),
            field("str_mailmoney", 0, 92, 100),
            button("btn_mailsend", 120, 92),
            button("btn_receive_item", 0, 130),
            button("btn_remove_item", 32, 130),
            button("btn_close", 96, 130),
        ],
    );
    let reader = vec![
        field("str_mailsubject", 0, 0, 120),
        field("str_sendername", 0, 20, 120),
        area("area_mailitem", [0, 40, 32, 72]),
        field("str_itemcount", 2, 52, 28),
        node(
            "str_mailtext",
            [36, 40, 145, 100],
            NodeKind::Text(toml::from_str("font = { role = 'ui', size = 12 }").unwrap()),
        ),
        field("str_mailmoney", 0, 100, 100),
        button("btn_receive_item", 0, 120),
        button("btn_remail", 32, 120),
        button("btn_close", 64, 120),
        button("btn_remove", 96, 120),
    ];
    for (name, rect, children) in [
        ("mail", [0, 0, 200, 215], vec![received, delete, send]),
        ("mail_read", [0, 0, 150, 160], reader),
    ] {
        source.insert(
            format!("ui/social-test/{name}.cslayout"),
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [800, 600],
                root: pane("root", rect, children),
            })
            .unwrap(),
        );
    }
    source
}

fn session(script: WorldScript) -> (FrontRuntime, FrameLoop, Recording) {
    let (mut front, mut clock, log) = movement_session_from(script, &letters_source(), |_| {});
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    (front, clock, log)
}

/// The letters fixture with the send page as a converted layout has it, in a 1024 × 768 design: the send group a
/// direct child of the root, the letter's multi-line `edit_text` (16 pt, no text) and after it the hint `str_warning`,
/// a 17 px high multi-line text at its top, 10 pt bold, in a colour of its own, with a string of the package.
fn hint_source() -> MemorySource {
    let mut source = letters_source();
    let asset = "ui/social-test/mail.cslayout";
    let bytes = source.read(asset, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut mail = layout::read(&bytes).unwrap();
    mail.design_size = [1024, 768];
    mail.root.rect = [0, 0, 330, 400];
    let send = mail
        .root
        .children
        .iter_mut()
        .find(|child| child.id == "group_mailsend")
        .unwrap();
    send.rect = [0, 0, 330, 400];
    let body = send
        .children
        .iter_mut()
        .find(|child| child.id == "edit_text")
        .unwrap();
    body.rect = [60, 166, 314, 390];
    body.kind = NodeKind::Entry(Entry {
        text: toml::from_str("font = { role = 'ui', size = 16 }").unwrap(),
        password: false,
        digits: false,
        multi_line: true,
        auto_scroll: false,
        replace_on_first_key: false,
        max_bytes: u16::MAX,
    });
    send.children.push(node(
        "str_warning",
        [59, 166, 317, 183],
        NodeKind::Text(
            toml::from_str(&format!(
                "font = {{ role = 'ui', size = 10, bold = true }}\ncolour = {HINT_COLOUR}\n\
                 single_line = false\nalign = 'left'\nvalign = 'top'\ntext = 'mail.letter_hint'\n"
            ))
            .unwrap(),
        ),
    ));
    source.insert(asset, layout::write(&mail).unwrap());
    let strings = source
        .read("strings/en/mail.toml", cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let strings = String::from_utf8(strings).unwrap();
    source.insert(
        "strings/en/mail.toml",
        format!("{strings}\n\"mail.letter_hint\" = \"Write the letter here\"\n"),
    );
    source
}

/// How many glyphs are drawn in the hint's colour inside its rectangle, over the whole UI.
fn hint_glyphs(front: &mut FrontRuntime) -> usize {
    let [l, t, r, b] = control(front, MAIL, HINT).rect.map(|n| n as f32);
    let mut list = cs_ui::draw::UiDrawList::default();
    front.draw_ui(&mut list);
    list.quads
        .iter()
        .filter(|quad| {
            let [x0, y0, x1, y1] = quad.rect;
            let [x, y] = [(x0 + x1) / 2.0, (y0 + y1) / 2.0];
            matches!(quad.texture, cs_ui::draw::UiTexture::GlyphAtlas(_))
                && quad.colour == HINT_COLOUR
                && (l..=r).contains(&x)
                && (t..=b).contains(&y)
        })
        .count()
}

/// Opens the mailbox from the task bar and lets its list arrive.
fn open(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    click(front, clock, "task_bar", "btn_00");
    settle(front, clock);
    assert!(shown(front, MAIL));
}

fn settle(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    for _ in 0..4 {
        clock.run(front);
    }
}

fn press(front: &mut FrontRuntime, clock: &mut FrameLoop, path: &str) {
    click(front, clock, MAIL, path);
    settle(front, clock);
}

fn text(front: &FrontRuntime, name: &str, path: &str) -> String {
    control(front, name, path).text.clone().unwrap_or_default()
}

fn head(id: u64, from: &str, subject: &str, sent: u64) -> LetterHead {
    LetterHead {
        id,
        kind: LetterKind::Player,
        from: from.into(),
        subject: subject.into(),
        sent,
        expires: SENT + 7 * 86_400,
        read: false,
        money: 0,
        item: None,
    }
}

fn list(letters: Vec<LetterHead>) -> Reply {
    Reply::MailList {
        capacity: 20,
        letters,
    }
}

fn body(id: u64, item: Option<ItemInst>) -> Reply {
    Reply::MailBody {
        id,
        text: "Body".into(),
        item,
    }
}

fn stack(count: u32) -> ItemInst {
    ItemInst {
        serial: 9,
        item: 7,
        count,
        durability: 0,
        state: 0,
        expires: None,
        props: vec![],
    }
}

/// The letter requests sent so far.
fn mail_requests(log: &Recording) -> Vec<M11> {
    requests(log)
        .into_iter()
        .filter(|request| {
            matches!(
                request,
                M11::MailListRequest {}
                    | M11::MailRead { .. }
                    | M11::MailDelete { .. }
                    | M11::MailTake { .. }
                    | M11::MailSend { .. }
            )
        })
        .collect()
}

/// The subjects the received tab's two lines show; an unused line shows none.
fn subjects(front: &FrontRuntime) -> [String; 2] {
    ["group_mail00", "group_mail01"].map(|line| {
        let path = format!("group_receive_item/{line}");
        if control(front, MAIL, &path).hidden {
            String::new()
        } else {
            text(front, MAIL, &format!("{path}/str_subject"))
        }
    })
}

/// A point on delete-tab line `index` away from its box.
fn off_the_box(front: &FrontRuntime, index: usize) -> CursorPosition {
    let line = control(
        front,
        MAIL,
        &format!("group_remove_item/group_remove_mail0{index}/area_remove_mail"),
    );
    let [left, top, _, _] = line.rect;
    CursorPosition {
        x: f64::from(left + 120),
        y: f64::from(top + 30),
    }
}

fn ticked(front: &FrontRuntime, path: &str) -> bool {
    matches!(&control(front, MAIL, path).control, ControlState::Button(button) if button.checked())
}

fn boxed(front: &FrontRuntime, index: usize) -> bool {
    ticked(
        front,
        &format!("group_remove_item/group_remove_mail0{index}/btn_check"),
    )
}

/// CSC-134 (Q-2493): on the delete tab a click on a line's box only ticks or unticks it, although the box lies inside
/// the line's area; a click elsewhere on the line opens the letter and unticks its box. `btn_remove_check_all` shows
/// unticked while any line of the page is. A page change hides the reader; a page button that changes nothing leaves
/// it.
#[test]
fn csc_134_q2493_a_box_click_only_ticks_and_a_line_click_opens_and_unticks() {
    let read = |id| LetterHead {
        read: true,
        ..head(id, "Sender", &format!("Letter {id}"), SENT + id)
    };
    let script = WorldScript::new(OWN)
        .on_send(
            M11::MailListRequest {},
            [(0, list(vec![read(1), read(2), read(3)]))],
        )
        .on_send(M11::MailRead { id: 3 }, [(0, body(3, None))])
        .on_send(M11::MailRead { id: 1 }, [(0, body(1, None))]);
    let (mut front, mut clock, log) = session(script);
    open(&mut front, &mut clock);
    press(&mut front, &mut clock, "group_receive_item/btn_remove_item");
    assert_eq!(text(&front, MAIL, "group_remove_item/str_remove_page"), "1 of 2");
    let check_all = "group_remove_item/btn_remove_check_all";
    let opened = |log: &Recording| {
        mail_requests(log)
            .into_iter()
            .filter(|request| matches!(request, M11::MailRead { .. }))
            .count()
    };
    let check = |index| format!("group_remove_item/group_remove_mail0{index}/btn_check");
    // The box is inside its line's area, as in a converted layout.
    let [l, t, r, b] = control(&front, MAIL, &check(0)).rect;
    let [al, at, ar, ab] = control(
        &front,
        MAIL,
        "group_remove_item/group_remove_mail00/area_remove_mail",
    )
    .rect;
    assert!(al <= l && r <= ar && at <= t && b <= ab);

    press(&mut front, &mut clock, &check(0));
    assert!(boxed(&front, 0), "the box ticks");
    assert_eq!(opened(&log), 0, "a box click opens nothing");
    assert!(!shown(&front, READ));
    assert!(!ticked(&front, check_all), "a line of the page is unticked");
    press(&mut front, &mut clock, &check(1));
    assert!(boxed(&front, 1));
    assert!(ticked(&front, check_all), "every line of the page is ticked");
    press(&mut front, &mut clock, &check(0));
    assert!(!boxed(&front, 0), "the box unticks");
    assert!(!ticked(&front, check_all));
    press(&mut front, &mut clock, &check(0));
    assert!(ticked(&front, check_all));
    assert_eq!(opened(&log), 0);

    let point = off_the_box(&front, 0);
    click_at(&mut front, &mut clock, point);
    settle(&mut front, &mut clock);
    assert_eq!(opened(&log), 1, "a click elsewhere on the line opens it");
    assert!(shown(&front, READ));
    assert_eq!(text(&front, READ, "str_mailsubject"), "Letter 3");
    assert!(!boxed(&front, 0), "opening the line unticks its box");
    assert!(boxed(&front, 1));
    assert!(!ticked(&front, check_all));
    // A box click with the reader open leaves the reader.
    press(&mut front, &mut clock, &check(1));
    assert!(!boxed(&front, 1));
    assert!(shown(&front, READ));
    assert_eq!(opened(&log), 1);

    // A page change hides the reader; a page button that changes nothing leaves it.
    press(&mut front, &mut clock, "group_remove_item/btn_remove_next");
    assert_eq!(text(&front, MAIL, "group_remove_item/str_remove_page"), "2 of 2");
    assert!(!shown(&front, READ), "a page change hides the reader");
    let point = off_the_box(&front, 0);
    click_at(&mut front, &mut clock, point);
    settle(&mut front, &mut clock);
    assert_eq!(opened(&log), 2);
    assert_eq!(text(&front, READ, "str_mailsubject"), "Letter 1");
    press(&mut front, &mut clock, "group_remove_item/btn_remove_next");
    assert!(
        shown(&front, READ),
        "a page button that changes nothing leaves it"
    );
    press(&mut front, &mut clock, "group_remove_item/btn_remove_pre");
    assert!(!shown(&front, READ));
}

/// Whether the box at `path` draws ticked: checked, held down, or with a pressed look left on it (UIS-030).
fn looks_ticked(front: &FrontRuntime, path: &str) -> bool {
    let node = control(front, MAIL, path);
    node.button_visual == ButtonVisual::Pressed
        || matches!(&node.control, ControlState::Button(button) if button.checked() || button.pressed())
}

/// CSC-134 (#219): a box the code unticks also looks unticked. "Select all" pressed twice, or once with every line
/// ticked, leaves every box unticked in its state and its look, a box ticked by a click included, and "delete" then
/// deletes nothing; opening a ticked line unticks its box's look as well as its state.
#[test]
fn csc_134_219_a_box_the_code_unticks_looks_unticked() {
    let read = |id| LetterHead {
        read: true,
        ..head(id, "Sender", &format!("Letter {id}"), SENT + id)
    };
    let script = WorldScript::new(OWN)
        .on_send(
            M11::MailListRequest {},
            [(0, list(vec![read(1), read(2), read(3)]))],
        )
        .on_send(M11::MailRead { id: 3 }, [(0, body(3, None))]);
    let (mut front, mut clock, log) = session(script);
    open(&mut front, &mut clock);
    press(&mut front, &mut clock, "group_receive_item/btn_remove_item");
    let check_all = "group_remove_item/btn_remove_check_all";
    let check = |index| format!("group_remove_item/group_remove_mail0{index}/btn_check");
    // Each line's box: (ticked, looks ticked).
    let boxes =
        |front: &FrontRuntime| [0, 1].map(|index| (boxed(front, index), looks_ticked(front, &check(index))));
    const UNTICKED: [(bool, bool); 2] = [(false, false); 2];

    // A box ticked by a click: the passes over it while it was ticked gave it the pressed look.
    press(&mut front, &mut clock, &check(0));
    assert_eq!(boxes(&front), [(true, true), (false, false)]);
    press(&mut front, &mut clock, check_all);
    assert_eq!(boxes(&front), [(true, true); 2], "select all ticks every line");
    assert!(looks_ticked(&front, check_all));
    press(&mut front, &mut clock, check_all);
    assert_eq!(boxes(&front), UNTICKED, "select all again unticks every line");
    assert!(!looks_ticked(&front, check_all));

    // Every line ticked by its own box, then "select all".
    press(&mut front, &mut clock, &check(0));
    press(&mut front, &mut clock, &check(1));
    assert_eq!(boxes(&front), [(true, true); 2]);
    press(&mut front, &mut clock, check_all);
    assert_eq!(boxes(&front), UNTICKED, "select all with every line ticked");
    assert!(!looks_ticked(&front, check_all));

    // "Delete" now deletes nothing, and no box looks ticked.
    press(&mut front, &mut clock, "group_remove_item/btn_remove_delete");
    assert!(
        !mail_requests(&log)
            .iter()
            .any(|request| matches!(request, M11::MailDelete { .. })),
        "{:?}",
        mail_requests(&log)
    );
    assert_eq!(boxes(&front), UNTICKED);

    // Opening a ticked line unticks its box in look and state.
    press(&mut front, &mut clock, &check(0));
    assert_eq!(boxes(&front)[0], (true, true));
    let point = off_the_box(&front, 0);
    click_at(&mut front, &mut clock, point);
    settle(&mut front, &mut clock);
    assert!(shown(&front, READ));
    assert_eq!(text(&front, READ, "str_mailsubject"), "Letter 3");
    assert_eq!(boxes(&front), UNTICKED, "opening the line unticks its box");
}

/// CSC-132 (Q-2495, Q-2513): `btn_search` lists only the received letters whose sender's name or subject contains the
/// entry's text, without regard to case, from page 1, and sends nothing; every press, with a text or without, hides
/// the reader and empties the entry, and the list stays as the press made it; `str_page` counts the listed letters
/// while `str_mailcount` still counts them all; Enter in the entry does nothing; a letter that arrives, leaves or is
/// read meanwhile goes through the same test; a press with an empty entry lists them all again; changing the tab or
/// closing the window empties the entry and ends the search.
#[test]
fn csc_132_q2495_the_search_lists_matching_letters_without_regard_to_case() {
    let letters = vec![
        head(1, "Rowan", "Harvest report", SENT + 5),
        head(2, "Mica", "rowan's seeds", SENT + 4),
        // Money keeps letter 3 on the tab once it is read.
        LetterHead {
            money: 10,
            ..head(3, "Elm", "Supplies", SENT + 3)
        },
        head(4, "ROWANA", "Hello", SENT + 2),
        head(5, "Birch", "Tea", SENT + 1),
    ];
    // Meanwhile letter 1 leaves, letter 2 is read and two letters arrive, one of them matching.
    let mut later: Vec<_> = letters.iter().filter(|letter| letter.id != 1).cloned().collect();
    later[0].read = true;
    later.push(head(6, "Oak", "From rOWan too", SENT + 9));
    later.push(head(7, "Pine", "Logs", SENT + 8));
    let script = WorldScript::new(OWN)
        .on_send(M11::MailListRequest {}, [(0, list(letters))])
        .on_send(M11::MailRead { id: 3 }, [(0, body(3, None))])
        .on_send(M11::MailRead { id: 2 }, [(0, body(2, None)), (0, list(later))]);
    let (mut front, mut clock, log) = session(script);
    open(&mut front, &mut clock);
    let page = |front: &FrontRuntime| text(front, MAIL, "group_receive_item/str_page");
    let count = |front: &FrontRuntime| text(front, MAIL, "group_receive_item/str_mailcount");
    let search = "group_receive_item/edit_search";
    assert_eq!(page(&front), "1 of 3");
    assert_eq!(count(&front), "5 / 20");
    press(&mut front, &mut clock, "group_receive_item/btn_next");
    assert_eq!(page(&front), "2 of 3");
    press(
        &mut front,
        &mut clock,
        "group_receive_item/group_mail00/area_mail",
    );
    assert!(shown(&front, READ), "letter 3 is open");
    let sent = mail_requests(&log);
    assert_eq!(sent, [M11::MailListRequest {}, M11::MailRead { id: 3 }]);

    // A press with a text hides the reader and empties the entry; the list stays filtered by that text (Q-2513).
    write(&mut front, &mut clock, MAIL, search, "rOwAn");
    press(&mut front, &mut clock, "group_receive_item/btn_search");
    assert!(!shown(&front, READ), "the search hides the reader");
    assert_eq!(text(&front, MAIL, search), "", "the search empties the entry");
    assert_eq!(page(&front), "1 of 2", "the matches, from page 1");
    assert_eq!(subjects(&front), ["Harvest report", "rowan's seeds"]);
    assert_eq!(count(&front), "5 / 20", "the count is still every letter");
    press(&mut front, &mut clock, "group_receive_item/btn_next");
    assert_eq!(page(&front), "2 of 2");
    assert_eq!(subjects(&front), ["Hello".to_owned(), String::new()]);
    press(&mut front, &mut clock, "group_receive_item/btn_pre");
    assert_eq!(mail_requests(&log), sent, "a search sends nothing");

    // Enter in the entry does nothing: the list keeps the last search.
    write(&mut front, &mut clock, MAIL, search, "elm");
    key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    settle(&mut front, &mut clock);
    assert_eq!(page(&front), "1 of 2");
    assert_eq!(subjects(&front), ["Harvest report", "rowan's seeds"]);
    assert_eq!(text(&front, MAIL, search), "elm");
    assert_eq!(mail_requests(&log), sent);

    // Reading letter 2 takes it off the tab; the list that follows drops letter 1 and adds 6 and 7.
    press(
        &mut front,
        &mut clock,
        "group_receive_item/group_mail01/area_mail",
    );
    assert_eq!(
        mail_requests(&log),
        [
            M11::MailListRequest {},
            M11::MailRead { id: 3 },
            M11::MailRead { id: 2 }
        ]
    );
    assert!(shown(&front, READ));
    assert_eq!(subjects(&front), ["From rOWan too", "Hello"]);
    assert_eq!(page(&front), "1 of 1");
    assert_eq!(count(&front), "5 / 20");

    // The typed text, pressed with the reader open: the reader hides, the entry empties, the list holds its matches.
    press(&mut front, &mut clock, "group_receive_item/btn_search");
    assert!(!shown(&front, READ));
    assert_eq!(text(&front, MAIL, search), "");
    assert_eq!(subjects(&front), ["Supplies".to_owned(), String::new()]);
    assert_eq!(page(&front), "1 of 1");
    // A second press, with the now empty entry, lists them all again.
    press(&mut front, &mut clock, "group_receive_item/btn_search");
    assert_eq!(page(&front), "1 of 3");
    assert_eq!(subjects(&front), ["From rOWan too", "Logs"]);

    // Changing the tab, or closing the window, empties the entry and ends the search.
    for leave in [
        "group_receive_item/btn_remove_item",
        "group_receive_item/btn_close",
    ] {
        write(&mut front, &mut clock, MAIL, search, "ELM");
        press(&mut front, &mut clock, "group_receive_item/btn_search");
        assert_eq!(subjects(&front), ["Supplies".to_owned(), String::new()]);
        assert_eq!(page(&front), "1 of 1");
        // Typed but not pressed: leaving empties it as well.
        write(&mut front, &mut clock, MAIL, search, "Pine");
        press(&mut front, &mut clock, leave);
        if shown(&front, MAIL) {
            press(&mut front, &mut clock, "group_remove_item/btn_receive_item");
        } else {
            open(&mut front, &mut clock);
        }
        assert_eq!(text(&front, MAIL, search), "", "{leave}");
        assert_eq!(page(&front), "1 of 3", "{leave}");
        assert_eq!(subjects(&front), ["From rOWan too", "Logs"], "{leave}");
    }
}

/// UIS-065 (Q-2487): no text of the letter windows hides under an item icon: the received lines' counts and the
/// reader's count, each on its icon, are drawn again over it, and the other texts lie beside the icons.
#[test]
fn uis_065_q2487_no_text_hides_under_a_letter_icon() {
    let parcel = |id, count, sent| LetterHead {
        item: Some(LetterItem { item: 7, count }),
        ..head(id, "Sender", &format!("Parcel {id}"), sent)
    };
    let script = WorldScript::new(OWN)
        .on_send(
            M11::MailListRequest {},
            [(0, list(vec![parcel(1, 15, SENT + 2), parcel(2, 3, SENT + 1)]))],
        )
        .on_send(M11::MailRead { id: 1 }, [(0, body(1, Some(stack(15))))]);
    let (mut front, mut clock, _) = session(script);
    open(&mut front, &mut clock);
    assert_eq!(
        text(&front, MAIL, "group_receive_item/group_mail00/str_count"),
        "15"
    );
    let icon = |quad: &cs_ui::draw::UiQuad| quad.texture.asset_id() == Some(ICON);
    assert_eq!(crate::texts_under_icons(&mut front, icon), Vec::<String>::new());
    press(
        &mut front,
        &mut clock,
        "group_receive_item/group_mail00/area_mail",
    );
    assert!(shown(&front, READ));
    assert_eq!(text(&front, READ, "str_itemcount"), "15");
    assert_eq!(crate::texts_under_icons(&mut front, icon), Vec::<String>::new());
}

/// CSC-135 (Q-2486), UIS-023: the send page's `str_warning` draws its text while the letter is empty, in a 1280 × 800
/// window: on the first open, again after the typed text is deleted, after a tab change and back and after Reply; not
/// while the letter has text. The hint is only shown and hidden, so it keeps its layout text (#215).
#[test]
fn csc_135_q2486_the_letter_hint_draws_while_the_letter_is_empty() {
    // Money keeps the letter on the received tab once it is read.
    let letter = LetterHead {
        money: 10,
        ..head(1, "Rowan", "Harvest report", SENT + 1)
    };
    let script = WorldScript::new(OWN)
        .on_send(M11::MailListRequest {}, [(0, list(vec![letter]))])
        .on_send(M11::MailRead { id: 1 }, [(0, body(1, None))]);
    let (mut front, mut clock, _) = movement_session_from(script, &hint_source(), |_| {});
    front.resize_ui([1280, 800], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    open(&mut front, &mut clock);
    press(&mut front, &mut clock, "group_receive_item/btn_mailsend");
    assert_eq!(text(&front, MAIL, BODY), "");
    assert!(hint_glyphs(&mut front) > 0, "the empty letter shows the hint");

    write(&mut front, &mut clock, MAIL, BODY, "Hi");
    settle(&mut front, &mut clock);
    assert_eq!(text(&front, MAIL, BODY), "Hi");
    assert_eq!(hint_glyphs(&mut front), 0, "a letter with text shows none");
    for _ in 0..2 {
        key(&mut front, &mut clock, KeyCode::Backspace, NamedKey::Backspace);
    }
    settle(&mut front, &mut clock);
    assert_eq!(text(&front, MAIL, BODY), "");
    assert!(
        hint_glyphs(&mut front) > 0,
        "deleted back to empty, the hint shows again"
    );

    press(&mut front, &mut clock, "group_mailsend/btn_receive_item");
    assert_eq!(hint_glyphs(&mut front), 0, "another tab hides the send page");
    press(&mut front, &mut clock, "group_receive_item/btn_mailsend");
    assert!(hint_glyphs(&mut front) > 0, "back on the send page");

    press(&mut front, &mut clock, "group_mailsend/btn_receive_item");
    press(
        &mut front,
        &mut clock,
        "group_receive_item/group_mail00/area_mail",
    );
    assert!(shown(&front, READ), "the letter is open");
    click(&mut front, &mut clock, READ, "btn_remail");
    settle(&mut front, &mut clock);
    assert!(!shown(&front, READ), "Reply hides the reader");
    assert_eq!(text(&front, MAIL, "group_mailsend/edit_receivername"), "Rowan");
    assert!(
        hint_glyphs(&mut front) > 0,
        "after Reply the empty letter shows the hint"
    );
}

const TO: &str = "group_mailsend/edit_receivername";

/// The letters fixture with bindings for keys typed into the send page beside a box: W walks, and Home pitches the
/// camera, a binding that only an entry with the text focus keeps from running. The shared box layout gets an
/// entry, for a box that asks for a text.
fn box_typing_source() -> MemorySource {
    let mut source = letters_source();
    let path = cs_profile::engine::controls::BINDINGS_FILE;
    let bindings = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    source.insert(
        path,
        format!(
            "{bindings}\n[[bind]]\naction='move_forward'\nkeys=['KeyW']\n[[bind]]\naction='pitch_down'\nkeys=['Home']\n"
        ),
    );
    let asset = "ui/message.cslayout";
    let mut message = layout::read(&source.read(asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    message.root.children.push(entry("entry", 22));
    source.insert(asset, layout::write(&message).unwrap());
    source
}

/// A session on [box_typing_source] with the mailbox's send page open.
fn send_page_session() -> (FrontRuntime, FrameLoop) {
    let script = WorldScript::new(OWN).on_send(M11::MailListRequest {}, [(0, list(vec![]))]);
    let (mut front, mut clock, _) = movement_session_from(script, &box_typing_source(), |_| {});
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    (front, clock)
}

fn post_box(front: &mut FrontRuntime, text: &str, prompt: bool) {
    front.ui.messages.post(
        &front.ui.windows,
        0,
        BoxRequest {
            role: "fixture.box".into(),
            title: None,
            text: text.into(),
            style: BoxStyle::Ok,
            prompt,
            ignore_keys: false,
        },
        BoxControls::default(),
    );
}

/// The shown box's entry text.
fn box_text(front: &FrontRuntime) -> Option<&str> {
    front
        .ui
        .messages
        .focused()
        .and_then(|message| message.prompt_text())
}

/// Asserts that the mail window's control `path` lies outside the shown box, so a click on it is the window's.
fn clear_of_the_box(front: &FrontRuntime, path: &str) {
    let tree = &front.ui.messages.focused().unwrap().tree;
    let [l, t, r, b] = tree.node(tree.root().unwrap()).unwrap().rect;
    let at = point(control(front, MAIL, path));
    assert!(
        !(f64::from(l)..f64::from(r)).contains(&at.x) || !(f64::from(t)..f64::from(b)).contains(&at.y),
        "{path} lies outside the box"
    );
}

/// A named key pressed and released, a frame each, with the actions the key bindings gave.
fn edit_key(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode, named: NamedKey) -> Vec<String> {
    let mut actions = Vec::new();
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            logical: LogicalKey::Named(named),
            location: Default::default(),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
        actions.extend(front.input.frame.actions.iter().cloned());
    }
    actions
}

// UIS-050, UIS-050A (Q-2532): with a box without an entry shown ("Reported"), a letter and Home, no entry focused,
// run their bindings (UIS-050). Beside the box, the send page's To takes the typing after a click into it: "Win"
// and the editing keys go into it and none of them runs a binding (W walks, I and N are window keys, Home pitches
// the camera). Escape answers the box and leaves To its text.
#[test]
fn uis_050a_q2532_typing_reaches_the_letters_to_beside_a_box_without_an_entry() {
    let (mut front, mut clock) = send_page_session();
    post_box(&mut front, "Reported", false);
    let mut actions = type_keys(&mut front, &mut clock, "n");
    actions.extend(edit_key(&mut front, &mut clock, KeyCode::Home, NamedKey::Home));
    assert_eq!(
        actions,
        ["hud.names", "pitch_down"],
        "UIS-050: with no entry focused the keys reach the bindings"
    );

    open(&mut front, &mut clock);
    press(&mut front, &mut clock, "group_receive_item/btn_mailsend");
    assert!(front.ui.messages.focused().is_some(), "the box is still shown");
    clear_of_the_box(&front, TO);
    click(&mut front, &mut clock, MAIL, TO);
    let mut actions = type_keys(&mut front, &mut clock, "Win");
    assert_eq!(text(&front, MAIL, TO), "Win");
    for (code, named) in [
        (KeyCode::Backspace, NamedKey::Backspace),
        (KeyCode::Home, NamedKey::Home),
        (KeyCode::Delete, NamedKey::Delete),
    ] {
        actions.extend(edit_key(&mut front, &mut clock, code, named));
    }
    assert_eq!(text(&front, MAIL, TO), "i");
    actions.extend(type_keys(&mut front, &mut clock, "W"));
    actions.extend(edit_key(&mut front, &mut clock, KeyCode::End, NamedKey::End));
    actions.extend(type_keys(&mut front, &mut clock, "n"));
    assert_eq!(text(&front, MAIL, TO), "Win");
    assert_eq!(
        actions,
        Vec::<String>::new(),
        "no key binding ran while typing into To"
    );
    assert!(front.ui.messages.focused().is_some(), "the box is still shown");

    let actions = edit_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(front.ui.messages.focused().is_none(), "Escape answers the box");
    assert!(shown(&front, MAIL), "the mail window stays open");
    assert_eq!(text(&front, MAIL, TO), "Win");
    assert_eq!(actions, Vec::<String>::new());
}

// UIS-050A (Q-2529, Q-2532): a box with an entry posted over the send page takes the typing; a click into To takes
// the text focus from the box's entry, so "Win" goes into To, not into the box nor to the bindings, while Enter
// still goes to the box, which answers.
#[test]
fn uis_050a_q2532_a_click_into_the_letters_to_takes_the_typing_from_a_box_entry() {
    let (mut front, mut clock) = send_page_session();
    open(&mut front, &mut clock);
    press(&mut front, &mut clock, "group_receive_item/btn_mailsend");
    post_box(&mut front, "Enter a charge", true);
    let mut actions = type_keys(&mut front, &mut clock, "ab");
    assert_eq!(box_text(&front), Some("ab"), "the box's entry has the typing");
    assert_eq!(text(&front, MAIL, TO), "");

    clear_of_the_box(&front, TO);
    click(&mut front, &mut clock, MAIL, TO);
    actions.extend(type_keys(&mut front, &mut clock, "Win"));
    assert_eq!(text(&front, MAIL, TO), "Win");
    assert_eq!(box_text(&front), Some("ab"));
    actions.extend(type_enter(&mut front, &mut clock));
    assert!(front.ui.messages.focused().is_none(), "Enter answers the box");
    assert_eq!(text(&front, MAIL, TO), "Win");
    assert_eq!(actions, Vec::<String>::new(), "no key binding ran");
}

/// The helper's popup and the line it says for a letter, with its one reply (NQP-025, NQP-052).
const POPUP: &str = "quest_popup";
const HELPER_LINE: &str = "A letter waits for you.";
const HELPER_REPLY: &str = "Who could have written?";

/// The letters fixture with the helper: its popup, a journal that speaks once quest 500 is done (NQP-052), and zone
/// 15, whose entry clears the helper's queue (HLP-090).
fn helper_source() -> MemorySource {
    let mut source = letters_source();
    source.insert(
        cs_profile::MANIFEST_ID,
        "name='test-social-helper'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\n\
         values=['hud','effects','social','helper_ui','quests_party_ui']",
    );
    source.insert(
        "profile/ui/quests_party.toml",
        "[nqp.helper]\nrequires = { quest = 500, status = 'done' }\n",
    );
    source.insert(
        "profile/ui/helper.toml",
        "[hlp.events]\nzones = [{ zones = [15], event = 'fixture_war_zone', clear = true }]\n",
    );
    let hud = source
        .read("strings/en/hud.toml", cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let mut hud: toml::Table = std::str::from_utf8(&hud).unwrap().parse().unwrap();
    hud.insert("hud.money.bonus".into(), "Coin multiplier {times}".into());
    source.insert("strings/en/hud.toml", toml::to_string(&hud).unwrap());
    source.insert(
        "strings/en/helper.toml",
        format!("\"helper.test.mail\" = {HELPER_LINE:?}\n\"helper.test.reply\" = {HELPER_REPLY:?}\n"),
    );
    let asset = "ui/social-test/quest_popup.cslayout";
    source.insert(
        asset,
        layout::write(&layout::Layout {
            format: layout::FORMAT_VERSION,
            design_size: [800, 600],
            root: pane(
                "root",
                [0, 0, 320, 90],
                vec![
                    field("txt_talk", 8, 5, 300),
                    field("txt_talk_ext", 8, 30, 300),
                    button("btn_0", 8, 60),
                    button("btn_1", 60, 60),
                ],
            ),
        })
        .unwrap(),
    );
    let registry = cs_formats::layout::registry::ASSET_ID;
    let bytes = source.read(registry, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut entries: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    entries.insert(
        POPUP.into(),
        toml::Value::Table(toml::Table::from_iter([(
            "layout".into(),
            toml::Value::String(asset.into()),
        )])),
    );
    source.insert(registry, toml::to_string(&entries).unwrap());
    source
}

/// One `mail` helper row, 2 s long, with one reply.
fn helper_rows(content: &mut cs_client::front::roles::FrontContent) {
    use cs_formats::table::{KeyRef, Lookup, Table, source};
    let engine = cs_profile::engine::engine_tables().unwrap();
    let schema = engine.get("helper_messages").unwrap();
    let rows = "[[row]]\nid=1\nevent='mail'\nspeaker='popup'\ntext='helper.test.mail'\n\
                answers=[{label='helper.test.reply',next=0}]\ntime=2.0\npriority=1\n";
    let compiled = source::compile_with_schema(
        schema,
        "tables/helper_messages.toml",
        rows.as_bytes(),
        &|_: &str, _: KeyRef<'_>| Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    content.tables.insert(
        "helper_messages".to_owned(),
        Table::from_bytes_expecting(&compiled.bytes, schema).unwrap(),
    );
}

/// The helper's line and reply while its popup shows.
fn helper_says(front: &FrontRuntime) -> Option<(String, String)> {
    let window = front
        .ui
        .windows
        .named_window(POPUP)
        .and_then(|id| front.ui.windows.window(id))?;
    window
        .visible()
        .then(|| (text(front, POPUP, "txt_talk_ext"), text(front, POPUP, "btn_1")))
}

/// CSC-131 (Q-2572): the mail alarm shows once a session, but the helper speaks for unread letters on the notice after
/// every `ZoneEntered`, the login's and each zone change's, after HLP-090's `clear`. The notice after reading a letter
/// (through the mailbox's line), and one after a zone change with none unread, raise nothing. In a capture's shape:
/// quest 500 done, three unread letters at entry, a war opening, then a zone change into a zone whose entry clears the
/// helper's queue; the notice comes while the zone loads.
#[test]
fn csc_131_q2572_the_helper_speaks_for_unread_letters_after_each_zone_entry() {
    use cs_client::{
        front::Screen,
        session::{
            npc::{QuestRecord, QuestStatus},
            war::WarPhase,
        },
    };
    let said = Some((HELPER_LINE.to_owned(), HELPER_REPLY.to_owned()));
    for unread in [2u16, 0] {
        let notice = |count, arrived| Reply::MailNotify {
            unread: count,
            letters: 3,
            capacity: 10,
            arrived,
        };
        let done = QuestRecord {
            quest: 500,
            status: QuestStatus::Done,
            step: 1,
            variant: 0,
            counters: vec![],
            completions: 0,
            completed_at: None,
        };
        let letters = (1..=3)
            .map(|id| head(id, "Sender", &format!("Letter {id}"), SENT + id))
            .collect();
        let script = WorldScript::new(OWN)
            .at(
                0,
                Reply::QuestList {
                    part: 0,
                    parts: 1,
                    records: vec![done],
                },
            )
            .at(30, notice(3, false))
            .at(
                240,
                Reply::WarState {
                    war: 9,
                    state: WarPhase::Open,
                    zones: vec![15],
                    seconds: None,
                    winner: None,
                    last_winner: None,
                },
            )
            .at(
                250,
                Reply::ZoneChange {
                    zone: 15,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            )
            .at(251, notice(unread, false))
            .on_send(M11::MailListRequest {}, [(0, list(letters))])
            .on_send(
                M11::MailRead { id: 3 },
                [(0, body(3, None)), (0, notice(2, false))],
            );
        let (mut front, mut clock, _) = movement_session_from(script, &helper_source(), helper_rows);
        front.resize_ui([800, 600], cs_ui::placement::UiScale::default());

        crate::run_until(&mut front, &mut clock, |front| helper_says(front).is_some());
        assert_eq!(helper_says(&front), said, "the notice at entry");
        crate::run_until(&mut front, &mut clock, |front| shown(front, "mail_alarm"));
        click(&mut front, &mut clock, "mail_alarm", "btn_ok");
        crate::run_until(&mut front, &mut clock, |front| helper_says(front).is_none());

        open(&mut front, &mut clock);
        press(
            &mut front,
            &mut clock,
            "group_receive_item/group_mail00/area_mail",
        );
        assert!(shown(&front, READ), "the letter opened");
        for _ in 0..20 {
            clock.run(&mut front);
            assert_eq!(helper_says(&front), None, "the notice after reading");
        }
        assert_ne!(
            front.world_player().unwrap().zone,
            15,
            "the read comes before the zone change"
        );

        crate::run_until(&mut front, &mut clock, |front| {
            front.screen() == Screen::World && front.world_player().is_some_and(|player| player.zone == 15)
        });
        let mut heard = None;
        for _ in 0..60 {
            clock.run(&mut front);
            heard = heard.or_else(|| helper_says(&front));
        }
        assert_eq!(
            heard,
            said.clone().filter(|_| unread > 0),
            "after the zone change with {unread} unread"
        );
    }
}
