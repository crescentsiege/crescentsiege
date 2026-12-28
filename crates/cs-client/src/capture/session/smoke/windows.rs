use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashSet},
    path::Path,
};

use cs_engine::assets::Result;
use cs_formats::{
    layout::{
        Rect, WindowStyle,
        registry::{Placement, WindowRegistry},
    },
    texture::{self, PixelFormat},
};
use cs_platform::input::{ButtonState, CursorPosition, InputEvent, MouseButton};
use cs_profile::{
    ProfileSource,
    engine::{
        controls::{self, Chord},
        hud::{self, Action, ActionArgument},
        items_ui::Options,
        skills_ui::Window,
        ui_bindings::hud::message_box_paths,
    },
};
use cs_ui::{
    BoxAnswer,
    controls::ControlState,
    draw::{UiDrawList, UiQuad},
    placement::contains,
    windows::WindowId,
};
use serde::Serialize;
use serde_json::{Value as Json, json};

use super::{
    Content, Live, RATE, Reading, binding, click, input, paced_frame, press_chord, queue_chord, tap, uint,
};
use crate::{
    front::{FrontRuntime, item_runtime},
    items::{core::window_at, preview},
};

pub(super) fn open(live: &mut Live<'_>, content: &Content, out: &Path) -> Result<Reading> {
    if live.front.screen() != crate::front::Screen::World {
        return Err("no in-world HUD".into());
    }
    let profile = live.front.content.profile.clone();
    let mut audit = Audit::new(content, out);
    audit.sample(live)?;
    let mut buttons = hud::taskbar_buttons(&profile);
    for variant in 0..2 {
        let mut pending = Vec::new();
        for button in buttons {
            let Some(rect) = task_rect(&live.front, &button.control) else {
                pending.push(button);
                continue;
            };
            open_button(live, &mut audit, &button, Some(rect))?;
        }
        buttons = pending;
        if variant == 0
            && let Some(rect) = task_rect(&live.front, "btn_change")
        {
            click(live, input::centre("btn_change", rect)?, MouseButton::Left)?;
        } else {
            break;
        }
    }
    for button in buttons {
        open_button(live, &mut audit, &button, None)?;
    }
    for row in profile
        .front_data()
        .bindings
        .clone()
        .unwrap_or_else(controls::default_bindings)
    {
        for chord in row.keys {
            let input = chord.to_string();
            let Some((name, toggle)) = window_binding(&row.action) else {
                audit.skipped.push(json!({
                    "input": input, "action": row.action, "reason": "not a window action",
                }));
                continue;
            };
            let target = WindowCheck::new(&live.front, name);
            if name != "clan" && !profile.front_data().windows.contains_key(name) {
                audit.skipped.push(json!({
                    "input": input, "action": row.action, "window": name, "reason": "window is not configured",
                }));
                continue;
            }
            let toggle = toggle && target.required_tab.is_none();
            let press = |live: &mut Live<'_>| press_chord(live, &chord);
            if let Some(attempt) = audit_input(live, &mut audit, &target, &input, &row.action, toggle, press)?
            {
                close_attempt(live, &mut audit, &target, attempt, |live| {
                    if toggle {
                        press(live)?;
                    }
                    Ok(toggle)
                })?;
            }
        }
    }
    let no_items = audit.icons == 0
        && live
            .front
            .hud
            .as_ref()
            .is_some_and(|hud| hud.items.core.copy.slots.is_empty());
    let mut measured = json!({
        "attempts": audit.attempts, "skipped": audit.skipped, "warnings": audit.warnings,
        "window_rectangles": audit.windows, "item_icons_checked": audit.icons,
        "model_previews_checked": audit.previews, "failures": audit.errors,
    });
    if no_items && let Some(fields) = measured.as_object_mut() {
        fields.insert("note".into(), json!("character has no items"));
    }
    let mut reading = Reading::new(audit.errors.is_empty(), measured);
    reading.frame = audit.frame;
    Ok(reading)
}

fn window_binding(action: &str) -> Option<(&str, bool)> {
    match action {
        "hud.minimap" => Some(("minimap", true)),
        "hud.world_map" => Some(("world_map", true)),
        _ => match action.split_once(':')? {
            ("window" | "window_keep", name) => Some((name, true)),
            ("window_open", name) => Some((name, false)),
            _ => None,
        },
    }
}

fn window_target(button: &hud::TaskbarButton) -> Option<&str> {
    match (button.action, button.arg.as_ref()) {
        (Action::Window | Action::WindowOpen | Action::WindowKeep, Some(ActionArgument::Text(name))) => {
            Some(name)
        }
        (Action::ConfirmWindow, Some(ActionArgument::ConfirmWindow(arg))) => Some(&arg.window),
        _ => None,
    }
}

fn open_button(
    live: &mut Live<'_>,
    audit: &mut Audit<'_>,
    button: &hud::TaskbarButton,
    rect: Option<[i32; 4]>,
) -> Result<()> {
    let Some(window) = window_target(button) else {
        audit.skip_button(button);
        return Ok(());
    };
    let action = format!("{:?}", button.action);
    if let Some(reason) = live.front.hud_player().button_block(button) {
        audit.skipped.push(json!({
            "input": button.control, "action": action, "window": window, "reason": reason,
        }));
        return Ok(());
    }
    let Some(rect) = rect else { return Ok(()) };
    let target = WindowCheck::new(&live.front, window);
    let toggle = toggles(&target, button);
    let point = input::centre(&button.control, rect)?;
    let source = hit_window(&live.front, point).filter(|&name| matches!(name, "task_bar" | SUBBAR));
    let source = source.map(str::to_owned);
    let press = |live: &mut Live<'_>| press_button(live, button, point);
    if let Some(attempt) = audit_input(live, audit, &target, &button.control, &action, toggle, press)? {
        close_attempt(live, audit, &target, attempt, |live| {
            let reachable = source
                .as_deref()
                .is_some_and(|name| hit_window(&live.front, point) == Some(name));
            if toggle && reachable {
                press(live)?;
            }
            Ok(toggle && reachable)
        })?;
        if window == SUBBAR {
            open_subbar_buttons(live, audit, button)?;
        }
    }
    Ok(())
}

const SUBBAR: &str = "task_bar_sub";

fn toggles(target: &WindowCheck<'_>, button: &hud::TaskbarButton) -> bool {
    target.required_tab.is_none() && matches!(button.action, Action::Window | Action::WindowKeep)
}

/// Presses a task-bar button as a player does and waits out its delay (HUD-033).
fn press_button(live: &mut Live<'_>, button: &hud::TaskbarButton, point: CursorPosition) -> Result<()> {
    hover(live, point)?;
    click(live, point, MouseButton::Left)?;
    for _ in 0..(f64::from(button.delay) * RATE).ceil() as usize {
        live.step()?;
    }
    if button.action == Action::ConfirmWindow {
        tap(live, "Enter")?;
    }
    Ok(())
}

/// HLP-021: the sub task bar's buttons can be pressed only while the bar is shown. Each of them is an attempt of
/// its own: the bar is opened with `opener`'s input right before every press, the target closes without relying on
/// the bar, and the bar is hidden again before the next attempt.
fn open_subbar_buttons(
    live: &mut Live<'_>,
    audit: &mut Audit<'_>,
    opener: &hud::TaskbarButton,
) -> Result<()> {
    let buttons: Vec<_> = live
        .front
        .smoke_subbar_controls()
        .into_iter()
        .map(|(button, _)| button)
        .collect();
    for (index, button) in buttons.iter().enumerate() {
        let Some(window) = window_target(button).filter(|&name| name != SUBBAR) else {
            continue;
        };
        let action = format!("{:?}", button.action);
        if let Some(reason) = live.front.hud_player().button_block(button) {
            audit.skipped.push(json!({
                "input": button.control, "action": action, "window": window, "reason": reason,
            }));
            continue;
        }
        show_subbar(live, opener)?;
        if subbar_point(&live.front, index).is_none() {
            audit.skipped.push(json!({
                "input": button.control, "action": action, "window": window,
                "reason": "control is not shown on the sub task bar",
            }));
            reset_subbar(live)?;
            continue;
        }
        let target = WindowCheck::new(&live.front, window);
        let toggle = toggles(&target, button);
        let under = RefCell::new(None);
        let press = |live: &mut Live<'_>| {
            let point = subbar_press_point(live, opener, index)?;
            *under.borrow_mut() = Some(hit_window(&live.front, point).map(str::to_owned));
            press_button(live, button, point)
        };
        let errors = audit.errors.len();
        let attempt = audit_input(live, audit, &target, &button.control, &action, toggle, press)?;
        if attempt.is_none()
            && let Some(under) = under.into_inner()
            && let Some(Json::Object(error)) = audit.errors.get_mut(errors)
            && error.get("input") == Some(&json!(button.control))
        {
            // Names the window that took the click when the press opened nothing.
            error.insert("under_cursor".into(), json!(under));
        }
        if let Some(attempt) = attempt {
            close_attempt(live, audit, &target, attempt, |live| {
                // The bar is not reopened to close the target: its button toggles only while still reachable.
                let point = visible(&live.front, SUBBAR)
                    .then(|| subbar_point(&live.front, index))
                    .flatten()
                    .filter(|&point| hit_window(&live.front, point) == Some(SUBBAR));
                if toggle && let Some(point) = point {
                    press_button(live, button, point)?;
                }
                Ok(toggle && point.is_some())
            })?;
        }
        reset_subbar(live)?;
    }
    Ok(())
}

/// Shows the sub task bar with its opener's input when it is hidden.
fn show_subbar(live: &mut Live<'_>, opener: &hud::TaskbarButton) -> Result<()> {
    if visible(&live.front, SUBBAR) {
        return Ok(());
    }
    let rect = task_rect(&live.front, &opener.control)
        .ok_or_else(|| format!("sub task bar opener {} is hidden", opener.control))?;
    press_button(live, opener, input::centre(&opener.control, rect)?)?;
    live.until("sub task bar to open", |front| visible(front, SUBBAR))?;
    settle(live, SUBBAR)
}

/// Opens the sub task bar and points at its button `index`, reopening the bar once if it hid meanwhile.
fn subbar_press_point(
    live: &mut Live<'_>,
    opener: &hud::TaskbarButton,
    index: usize,
) -> Result<CursorPosition> {
    for _ in 0..2 {
        show_subbar(live, opener)?;
        let point = subbar_point(&live.front, index).ok_or("sub task bar button is not shown")?;
        hover(live, point)?;
        if visible(&live.front, SUBBAR) {
            return Ok(point);
        }
    }
    Err(format!("sub task bar hid before its button {index} was pressed").into())
}

fn subbar_point(front: &FrontRuntime, index: usize) -> Option<CursorPosition> {
    let (button, rect) = front.smoke_subbar_controls().into_iter().nth(index)?;
    input::centre(&button.control, rect?).ok()
}

/// Hides the sub task bar between attempts, as the cleanup after a failed attempt does for other windows.
fn reset_subbar(live: &mut Live<'_>) -> Result<()> {
    if let Some(id) = live.front.ui.windows.named_window(SUBBAR)
        && live
            .front
            .ui
            .windows
            .window(id)
            .is_some_and(|window| window.visible())
    {
        live.front.ui.windows.hide_immediately(id);
    }
    live.step()
}

fn task_rect(front: &FrontRuntime, role: &str) -> Option<[i32; 4]> {
    front
        .hud
        .as_ref()?
        .smoke_task_control(&front.ui.windows, &front.content.profile, role)
}

fn settle(live: &mut Live<'_>, name: &str) -> Result<()> {
    live.until(&format!("{name} placement to settle"), |front| {
        front
            .ui
            .windows
            .named_window(name)
            .and_then(|id| front.ui.windows.window(id))
            .is_none_or(|window| !window.sliding())
    })
}

fn visible(front: &FrontRuntime, name: &str) -> bool {
    front
        .visible_windows()
        .any(|(_, window)| window.name() == name && window.accepts_input())
}

struct WindowCheck<'a> {
    action_target: &'a str,
    window: &'a str,
    required_tab: Option<&'static str>,
}

impl<'a> WindowCheck<'a> {
    fn new(front: &FrontRuntime, action_target: &'a str) -> Self {
        if action_target == "clan" {
            Self {
                action_target,
                window: "status",
                required_tab: Some(front.clan_page()),
            }
        } else {
            Self {
                action_target,
                window: action_target,
                required_tab: None,
            }
        }
    }

    fn page<'f>(&self, front: &'f FrontRuntime) -> Option<&'f str> {
        if self.window != "status" {
            return None;
        }
        let hud = front.hud.as_ref()?;
        let ui = &front.ui.windows;
        let page = hud.item_info.status.active_page(&hud.item_windows, ui)?;
        Some(ui.window(page)?.name())
    }

    fn shown(&self, front: &FrontRuntime) -> bool {
        let page = self.page(front);
        visible(front, self.window)
            && self.required_tab.is_none_or(|required| page == Some(required))
            && page.is_none_or(|page| visible(front, page))
    }

    fn focused(&self, front: &FrontRuntime, tab: Option<&str>) -> bool {
        let ui = &front.ui.windows;
        ui.focused_target()
            .and_then(|id| ui.window(id))
            .is_some_and(|window| {
                self.includes(front, window.name(), tab)
                    && !window.has_style(WindowStyle::PassesEscape)
                    && !window.has_style(WindowStyle::IgnoresEscape)
            })
    }

    fn includes(&self, front: &FrontRuntime, name: &str, tab: Option<&str>) -> bool {
        name == self.window || tab == Some(name) || self.page(front) == Some(name)
    }

    fn settle(&self, live: &mut Live<'_>, tab: Option<&str>) -> Result<()> {
        settle(live, self.window)?;
        if let Some(tab) = tab {
            settle(live, tab)?;
        }
        Ok(())
    }

    fn closed(&self, live: &mut Live<'_>, tab: Option<&str>) -> Result<bool> {
        if visible(&live.front, self.window) {
            return Ok(false);
        }
        // The status page stays up until the frame finishes sliding out.
        self.settle(live, tab)?;
        Ok(!live
            .front
            .visible_windows()
            .any(|(_, window)| self.includes(&live.front, window.name(), tab)))
    }

    fn cleanup(&self, live: &mut Live<'_>, tab: Option<&str>, before: &HashSet<WindowId>) -> Result<()> {
        let opened: Vec<_> = live
            .front
            .visible_windows()
            .filter(|(id, window)| !before.contains(id) || self.includes(&live.front, window.name(), tab))
            .map(|(id, _)| id)
            .collect();
        for id in opened {
            live.front.ui.windows.hide_immediately(id);
        }
        live.step()
    }
}

fn close_attempt(
    live: &mut Live<'_>,
    audit: &mut Audit<'_>,
    target: &WindowCheck<'_>,
    opened: OpenAttempt,
    toggle: impl FnOnce(&mut Live<'_>) -> Result<bool>,
) -> Result<()> {
    let name = target.window;
    let attempt = audit
        .attempts
        .get_mut(opened.index)
        .ok_or("missing window attempt")?;
    let tab = attempt.tab.as_deref();
    let closed_by = if target.closed(live, tab)? {
        Some("child input")
    } else if toggle(live)? && target.closed(live, tab)? {
        Some("same toggle")
    } else {
        let mut method = None;
        if let Some(point) = covering_close_point(&live.front, name) {
            // Let pointer ownership move off the control that opened the window.
            hover(live, point)?;
            click(live, point, MouseButton::Left)?;
            if target.closed(live, tab)? {
                method = Some("close control");
            }
        }
        if method.is_none() && target.focused(&live.front, tab) {
            tap(live, "Escape")?;
            if target.closed(live, tab)? {
                method = Some("Escape");
            }
        }
        method
    };
    if let Some(method) = closed_by {
        attempt.closed_by = Some(method);
        // Closing the world map by mouse hides it before the client restores the windows it
        // covered. Let restoration run before the next attempt records its source and baseline.
        return live.step();
    }
    audit.errors.push(json!({
        "window": name, "input": attempt.input, "error": "window did not close by player input",
    }));
    let tab = attempt.tab.clone();
    audit.sample(live)?;
    target.cleanup(live, tab.as_deref(), &opened.before)
}

struct OpenAttempt {
    index: usize,
    before: HashSet<WindowId>,
}

fn audit_input(
    live: &mut Live<'_>,
    audit: &mut Audit<'_>,
    target: &WindowCheck<'_>,
    input: &str,
    action: &str,
    toggle: bool,
    mut press: impl FnMut(&mut Live<'_>) -> Result<()>,
) -> Result<Option<OpenAttempt>> {
    let name = target.window;
    let mut number = 1;
    loop {
        let before = live.front.visible_windows().map(|(id, _)| id).collect();
        let was_open = target.shown(&live.front);
        let previous_tab = target.page(&live.front).map(str::to_owned);
        live.front.capture_window_refusal = None;
        press(live)?;
        let closed = toggle && was_open && target.closed(live, previous_tab.as_deref())?;
        if !closed {
            for _ in 0..15 {
                if target.shown(&live.front)
                    || live
                        .front
                        .capture_window_refusal
                        .as_ref()
                        .is_some_and(|(window, _)| window == target.action_target)
                {
                    break;
                }
                paced_frame(live)?;
            }
        }
        let shown = target.shown(&live.front);
        let tab = target
            .page(&live.front)
            .map(str::to_owned)
            .or(previous_tab)
            .or_else(|| target.required_tab.map(str::to_owned));
        let attempt = Attempt {
            window: name.into(),
            tab: tab.clone(),
            input: input.into(),
            action: action.into(),
            press: number,
            was_open,
            opened: shown,
            closed_by: closed.then_some("same toggle"),
        };
        if !shown
            && let Some((window, reason)) = live.front.capture_window_refusal.take()
            && window == target.action_target
        {
            let mut skipped = serde_json::to_value(attempt)?;
            if let Some(fields) = skipped.as_object_mut() {
                fields.insert("reason".into(), json!(reason));
            }
            audit.skipped.push(skipped);
            return Ok(None);
        }
        let index = audit.attempts.len();
        audit.attempts.push(attempt);
        if shown {
            target.settle(live, tab.as_deref())?;
        }
        if closed && number == 1 {
            number = 2;
            continue;
        }
        if !shown {
            audit.errors.push(json!({
                "window": name, "tab": tab, "input": input, "action": action,
                "error": "no visible window opened",
            }));
        }
        audit.sample(live)?;
        if !shown {
            target.cleanup(live, tab.as_deref(), &before)?;
        }
        return Ok(shown.then_some(OpenAttempt { index, before }));
    }
}

#[derive(Serialize)]
struct Attempt {
    window: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tab: Option<String>,
    input: String,
    action: String,
    press: u8,
    was_open: bool,
    opened: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    closed_by: Option<&'static str>,
}

struct DrawnIcon {
    window: String,
    cell: [f32; 4],
    quad: UiQuad,
}

thread_local! {
    static DRAWN_ICONS: RefCell<Option<Vec<DrawnIcon>>> = const { RefCell::new(None) };
}

fn trace_icons(draw: impl FnOnce()) -> Vec<DrawnIcon> {
    let previous = DRAWN_ICONS.replace(Some(Vec::new()));
    draw();
    DRAWN_ICONS.replace(previous).unwrap_or_default()
}

/// Observe the quad emitted by the ordinary item painter while the smoke host is drawing.
pub(crate) fn observe_item_icon(window: &str, cell: [f32; 4], quad: &UiQuad) {
    DRAWN_ICONS.with_borrow_mut(|icons| {
        if let Some(icons) = icons {
            icons.push(DrawnIcon {
                window: window.into(),
                cell,
                quad: quad.clone(),
            });
        }
    });
}

struct Audit<'a> {
    content: &'a Content,
    out: &'a Path,
    frame: Option<String>,
    attempts: Vec<Attempt>,
    skipped: Vec<Json>,
    warnings: Vec<Json>,
    window_rects: BTreeSet<(String, [i32; 4])>,
    windows: Vec<Json>,
    sampled_icons: BTreeSet<(String, String, [u32; 4], [u32; 4])>,
    decoded: BTreeMap<String, Alpha>,
    icons: usize,
    previews: usize,
    errors: Vec<Json>,
}

impl<'a> Audit<'a> {
    fn new(content: &'a Content, out: &'a Path) -> Self {
        Self {
            content,
            out,
            frame: None,
            attempts: Vec::new(),
            skipped: Vec::new(),
            warnings: Vec::new(),
            window_rects: BTreeSet::new(),
            windows: Vec::new(),
            sampled_icons: BTreeSet::new(),
            decoded: BTreeMap::new(),
            icons: 0,
            previews: 0,
            errors: Vec::new(),
        }
    }

    fn sample(&mut self, live: &mut Live<'_>) -> Result<()> {
        let mut draw = UiDrawList::default();
        let icons = trace_icons(|| live.front.draw_ui(&mut draw));
        for icon in icons {
            self.icon(&icon);
        }
        live.renderer.scene.prepare_dynamic_ui(&live.front, &mut draw)?;
        if draw
            .quads
            .iter()
            .any(|quad| quad.texture.asset_id() == Some(preview::TEXTURE))
            && live.renderer.scene.inventory_preview(&live.front)?.is_none()
        {
            self.errors
                .push(json!({"preview": preview::TEXTURE, "error": "preview area has no rendered model"}));
        }
        for (_, window) in live
            .front
            .visible_windows()
            .filter(|(_, window)| window.layout_asset().is_some())
        {
            if self
                .window_rects
                .insert((window.name().to_owned(), window.rect()))
            {
                self.windows
                    .push(json!({"window": window.name(), "rect": window.rect()}));
                self.window_geometry(
                    window,
                    &live.front.ui.windows,
                    &live.front.content.profile.front_data().windows,
                );
            }
        }
        for quad in &draw.quads {
            let Some(id) = quad.texture.asset_id() else {
                continue;
            };
            let area = match id {
                preview::TEXTURE => live.front.inventory_preview().map(|(rect, _)| rect),
                preview::ITEM_TEXTURE => live.front.item_preview().map(|request| request.rect),
                preview::CLOAK_TEXTURE => live.front.cloak_character_preview().map(|request| request.rect),
                preview::FAMILIAR_TEXTURE => live
                    .front
                    .familiar_character_preview()
                    .map(|request| request.rect),
                crate::front::clan_runtime::symbols::CHARACTER_TEXTURE => {
                    live.front.symbol_character_preview().map(|request| request.rect)
                }
                _ => continue,
            };
            self.previews += 1;
            if area.is_none_or(|area| !inside(quad.rect, area.map(|n| n as f32))) {
                self.errors
                    .push(json!({"preview": id, "quad": quad.rect, "area": area}));
            }
        }
        if !self.errors.is_empty() && self.frame.is_none() {
            let frame = "step-5.png";
            match live.save_frame(&self.out.join(frame)) {
                Ok(()) => self.frame = Some(frame.into()),
                Err(error) => self.errors.push(json!({"frame_error": error.to_string()})),
            }
        }
        Ok(())
    }

    fn skip_button(&mut self, button: &hud::TaskbarButton) {
        self.skipped.push(json!({
            "input": button.control, "action": format!("{:?}", button.action), "reason": "not a window action",
        }));
    }

    fn window_geometry(
        &mut self,
        window: &cs_ui::windows::UiWindow,
        manager: &cs_ui::windows::WindowManager,
        registry: &WindowRegistry,
    ) {
        let viewport = manager.viewport();
        let rect = window.rect();
        let own = own_origin_overhang(window, manager, registry);
        let layout = window
            .tree
            .root()
            .and_then(|root| window.tree.layout_rect(root))
            .unwrap_or(rect);
        let [left, top, right, bottom] = rect.map(i64::from);
        let [layout_left, layout_top, layout_right, layout_bottom] = layout.map(i64::from);
        let [width, height] = viewport.map(i64::from);
        for (axis, start, end, limit, layout_size, own) in [
            ("x", left, right, width, layout_right - layout_left, own[0]),
            ("y", top, bottom, height, layout_bottom - layout_top, own[1]),
        ] {
            let oversized = layout_size > limit;
            // TST-042 step 5 (Q-1844): a window past the edge by its own layout's negative origin, placed there by an
            // equal anchor offset (MAP-126), is judged as if it started at the edge, but only up to that overhang.
            let overhang = own.filter(|&(_, pixels)| start < 0 && -start <= pixels);
            let from = if overhang.is_some() { 0 } else { start };
            let fits = if oversized {
                from == 0
            } else {
                from >= 0 && end <= limit
            };
            if !fits || end <= start {
                self.errors.push(json!({
                    "window": window.name(), "rect": rect, "axis": axis, "viewport": viewport,
                }));
                continue;
            }
            if let Some((offset, _)) = overhang {
                self.warnings.push(json!({
                    "window": window.name(), "rect": rect, "axis": axis, "overhang_px": -start,
                    "anchor_offset": offset, "warning": "window placed past viewport edge by its layout's own origin",
                }));
            }
            if oversized {
                self.warnings.push(json!({
                    "window": window.name(), "rect": rect, "axis": axis, "overflow_px": (end - limit).max(0),
                    "warning": "window layout exceeds viewport",
                }));
            }
        }
    }

    fn icon(&mut self, drawn: &DrawnIcon) {
        let quad = &drawn.quad;
        let Some(id) = quad.texture.asset_id() else { return };
        if !self.sampled_icons.insert((
            drawn.window.clone(),
            id.to_owned(),
            quad.rect.map(f32::to_bits),
            quad.uv.map(f32::to_bits),
        )) {
            return;
        }
        self.icons += 1;
        if drawn
            .cell
            .into_iter()
            .zip(quad.rect)
            .any(|(expected, actual)| (expected - actual).abs() > 1.0)
        {
            self.errors
                .push(json!({"window": drawn.window, "icon": id, "quad": quad.rect, "cell": drawn.cell}));
        }
        let alpha = match self.decoded.entry(id.into()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => match Alpha::read(self.content, id) {
                Ok(alpha) => entry.insert(alpha),
                Err(error) => {
                    self.errors.push(json!({"icon": id, "error": error.to_string()}));
                    return;
                }
            },
        };
        let deficits = alpha.far_edge_gaps(quad);
        if deficits.is_none_or(|(missing, allowed)| {
            missing
                .into_iter()
                .zip(allowed)
                .any(|(gap, tolerance)| gap > tolerance + 0.0001)
        }) {
            self.errors.push(json!({"icon": id, "texture_size": alpha.size, "uv": quad.uv, "quad": quad.rect,
                "missing_right_bottom_texels": deficits.map(|(gap, _)| gap), "allowed_texels": deficits.map(|(_, allowed)| allowed)}));
        }
    }
}

/// Per axis, the overhang a window may have past the left or top viewport edge because its registry entry anchors
/// it with an offset equal to its own layout root's negative origin (MAP-126's chat at x = -2): that offset in layout
/// units, and the overhang in pixels.
fn own_origin_overhang(
    window: &cs_ui::windows::UiWindow,
    manager: &cs_ui::windows::WindowManager,
    registry: &WindowRegistry,
) -> [Option<(i32, i64)>; 2] {
    let Some(Placement::Anchor(anchor)) = registry.get(window.name()).map(|entry| &entry.place) else {
        return [None; 2];
    };
    let Some(layout) = window.layout_asset().and_then(|asset| manager.layout(asset)) else {
        return [None; 2];
    };
    let [x, y, ..] = layout.root.rect;
    [(x, anchor.offset[0]), (y, anchor.offset[1])].map(|(origin, offset)| {
        (origin < 0 && offset == origin)
            .then(|| (offset, i64::from(manager.scale().pixels(origin.saturating_neg()))))
    })
}

fn inside([l, t, r, b]: [f32; 4], [x0, y0, x1, y1]: [f32; 4]) -> bool {
    l >= x0 && t >= y0 && r <= x1 && b <= y1 && r > l && b > t
}

struct Alpha {
    size: (u32, u32),
    opaque: Vec<bool>,
}

impl Alpha {
    fn read(content: &Content, id: &str) -> Result<Self> {
        let bytes = content.read(id, texture::MAX_ASSET_BYTES)?;
        let asset = texture::read(&bytes)?;
        let info = asset.info();
        if info.shape != texture::TextureShape::D2 {
            return Err("item icon is not a 2D texture".into());
        }
        let caps = texture::DeviceCaps::default();
        let format = texture::target_format(info.payload, caps)?;
        let data = texture::prepare_top(&asset, caps)?;
        let (width, height) = (info.width as usize, info.height as usize);
        let mut opaque = vec![true; width * height];
        match format {
            PixelFormat::Rgba8 | PixelFormat::Bgra8 => {
                for (opaque, pixel) in opaque.iter_mut().zip(data.as_chunks::<4>().0) {
                    *opaque = pixel.last().is_some_and(|alpha| *alpha > 0);
                }
            }
            PixelFormat::Bc1Rgba | PixelFormat::Bc2 | PixelFormat::Bc3 | PixelFormat::Bc7 => {
                let (_, _, bytes) = format.block_layout();
                let stride = width.div_ceil(4);
                for (index, block) in data.chunks_exact(bytes as usize).enumerate() {
                    let mut pixels = [0; 64];
                    match format {
                        PixelFormat::Bc1Rgba => bcdec_rs::bc1(block, &mut pixels, 16),
                        PixelFormat::Bc2 => bcdec_rs::bc2(block, &mut pixels, 16),
                        PixelFormat::Bc3 => bcdec_rs::bc3(block, &mut pixels, 16),
                        _ => bcdec_rs::bc7(block, &mut pixels, 16),
                    }
                    for (pixel, rgba) in pixels.as_chunks::<4>().0.iter().enumerate() {
                        let x = (index % stride) * 4 + pixel % 4;
                        let y = (index / stride) * 4 + pixel / 4;
                        if x < width
                            && y < height
                            && let Some(opaque) = opaque.get_mut(y * width + x)
                        {
                            *opaque = rgba.last().is_some_and(|alpha| *alpha > 0);
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(Self {
            size: (info.width, info.height),
            opaque,
        })
    }

    fn far_edge_gaps(&self, quad: &UiQuad) -> Option<([f32; 2], [f32; 2])> {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let [u, v, r, b] = quad.uv;
        let [x, y, right, bottom] = quad.rect;
        let [l, t, r, b] = [u * w, v * h, r * w, b * h];
        if r <= l || b <= t || right <= x || bottom <= y {
            return None;
        }
        let mut furthest: Option<[u32; 2]> = None;
        for ty in t.floor() as u32..(b.ceil() as u32).min(self.size.1) {
            for tx in l.floor() as u32..(r.ceil() as u32).min(self.size.0) {
                let offset = ty as usize * self.size.0 as usize + tx as usize;
                if self.opaque.get(offset) == Some(&true) {
                    let [r, b] = furthest.unwrap_or_default();
                    furthest = Some([r.max(tx + 1), b.max(ty + 1)]);
                }
            }
        }
        let [covered_right, covered_bottom] = furthest?.map(|n| n as f32);
        Some((
            [(r - covered_right).max(0.0), (b - covered_bottom).max(0.0)],
            [(r - l) / (right - x), (b - t) / (bottom - y)],
        ))
    }
}

#[derive(Default, Serialize)]
pub(super) struct SkillAssignment {
    window_under_cursor: Option<String>,
    hotkey_bar: Option<HotkeyBar>,
    ui_actions: Vec<Json>,
    /// The text of each message box the step closed with its OK control before its first input, in order; step 4
    /// reports it as its own `dismissed_boxes`.
    #[serde(skip)]
    pub(super) dismissed_boxes: Vec<String>,
}

/// The most message boxes [`close_message_boxes`] closes in one call.
const MAX_DISMISSED_BOXES: usize = 8;

/// Closes every open message box as a player does: a left click on the front box's OK control, until none is open.
/// A focused box keeps the keys (UIS-051, Q-1842), such as an IWN-033 status warning box a level change opened, so
/// step 4 closes them before its first input. Each closed box's text is added to `dismissed`. Fails when the front
/// box shows no OK control, when a click leaves it open, or when boxes are still open after
/// [`MAX_DISMISSED_BOXES`] clicks.
pub(super) fn close_message_boxes(live: &mut Live<'_>, dismissed: &mut Vec<String>) -> Result<()> {
    let [_, _, _, ok, ..] = message_box_paths(&live.front.content.profile);
    for _ in 0..MAX_DISMISSED_BOXES {
        let Some(message) = live.front.ui.messages.focused() else {
            return Ok(());
        };
        let text = message.request().text.clone();
        let rect = (!ok.is_empty() && message.has_answer(BoxAnswer::Ok))
            .then(|| message.tree.find(ok.split('/')))
            .flatten()
            .filter(|&node| message.tree.is_visible(node))
            .and_then(|node| message.tree.node(node))
            .map(|node| node.rect)
            .ok_or_else(|| format!("message box {text:?} shows no OK control to close it with"))?;
        let point = input::centre("message box OK", rect)?;
        click(live, point, MouseButton::Left)?;
        if live
            .front
            .ui
            .messages
            .visible()
            .any(|message| message.request().text == text)
        {
            return Err(format!("message box {text:?} stayed open after a click on its OK control").into());
        }
        dismissed.push(text);
    }
    match live.front.ui.messages.focused() {
        None => Ok(()),
        Some(message) => Err(format!(
            "message box {:?} is still open after closing {MAX_DISMISSED_BOXES} boxes",
            message.request().text
        )
        .into()),
    }
}

#[derive(Serialize)]
struct HotkeyBar {
    visible: bool,
    page: u8,
    empty_slots: usize,
}

pub(super) fn cast_skill(live: &mut Live<'_>, skill: u32, assignment: &mut SkillAssignment) -> Result<Chord> {
    assignment.hotkey_bar = hotkey_bar(&live.front);
    if !visible(&live.front, "skills") {
        let key = binding(&live.front.content.profile, "window:skills")
            .or_else(|_| binding(&live.front.content.profile, "window_open:skills"));
        if let Ok(chord) = key {
            press_chord(live, &chord)?;
        } else {
            let button = hud::taskbar_buttons(&live.front.content.profile)
                .into_iter()
                .find(|row| matches!(&row.arg, Some(ActionArgument::Text(name)) if name == "skills"))
                .ok_or("no player input opens the skill window")?;
            let rect = task_rect(&live.front, &button.control).ok_or("skills button is hidden")?;
            click(live, input::centre(&button.control, rect)?, MouseButton::Left)?;
        }
    }
    live.until("skills window", |front| visible(front, "skills"))?;
    let row = live
        .front
        .content
        .tables
        .get("skills")
        .and_then(|table| table.get(skill));
    let tree = row.and_then(|row| uint(row, "tree"));
    if tree
        != live
            .front
            .hud
            .as_ref()
            .and_then(|hud| hud.skill_window.selected_tree())
        && let Some(button) = tree
            .and_then(|tree| live.front.content.tables.get("skill_trees")?.get(tree))
            .and_then(|row| uint(row, "button"))
        && let Some(rect) = skill_control(&live.front, &format!("tab_{button}"))
    {
        let point = input::centre("skill tree tab", rect)?;
        expose_skill_point(live, point, assignment)?;
        click(live, point, MouseButton::Left)?;
    }
    let pages = live
        .front
        .hud
        .as_ref()
        .map_or(1, |hud| hud.skill_window.page_count());
    for _ in 0..pages {
        // The skills window slides in when it opens; its slots move until it settles.
        settle(live, Window::Skills.name())?;
        if let Some(rect) = skill_rect(&live.front, skill) {
            let point = input::centre("speed skill", rect)?;
            hover(live, point)?;
            assignment.window_under_cursor = hit_window(&live.front, point).map(str::to_owned);
            let exposed = expose_skill_point(live, point, assignment);
            assignment.window_under_cursor = hit_window(&live.front, point).map(str::to_owned);
            assignment.hotkey_bar = hotkey_bar(&live.front);
            exposed?;
            let bar = assignment
                .hotkey_bar
                .as_ref()
                .ok_or("hotkey bar state is unavailable")?;
            if !bar.visible {
                return Err("hotkey bar is hidden".into());
            }
            if bar.empty_slots == 0 {
                return Err(format!("hotkey bar page {} has no empty slot", bar.page).into());
            }
            // The skill window's right-click gesture assigns the first free hotkey.
            click(live, point, MouseButton::Right)?;
            let slot = live
                .front
                .hud
                .as_ref()
                .and_then(|hud| hud.items.hotkey.active_skill_slot(skill))
                .ok_or_else(|| format!("skill {skill} was not assigned to a hotkey"))?;
            let chord = binding(&live.front.content.profile, &format!("hotkey:{slot}"))?;
            queue_chord(live, &chord, ButtonState::Pressed)?;
            return Ok(chord);
        }
        let Some(rect) = skill_control(&live.front, "next") else {
            break;
        };
        let point = input::centre("next skill page", rect)?;
        expose_skill_point(live, point, assignment)?;
        click(live, point, MouseButton::Left)?;
    }
    Err(format!("skill {skill} is unavailable on the player's skill pages").into())
}

/// Closes the skills window [`cast_skill`] opened, by player input, so the windows step starts with it closed: its
/// toggle key or task-bar button again, else its close control, else Escape while it has the focus. Returns how it
/// closed, or `None` when it was not open.
pub(super) fn close_skills(live: &mut Live<'_>) -> Result<Option<&'static str>> {
    let name = Window::Skills.name();
    let target = WindowCheck::new(&live.front, name);
    if !target.shown(&live.front) {
        return Ok(None);
    }
    let profile = &live.front.content.profile;
    if let Ok(chord) = binding(profile, "window:skills") {
        press_chord(live, &chord)?;
        if target.closed(live, None)? {
            return Ok(Some("same toggle"));
        }
    } else if let Some(button) = hud::taskbar_buttons(profile)
        .into_iter()
        .find(|row| matches!(&row.arg, Some(ActionArgument::Text(window)) if window == name))
        && let Some(rect) = task_rect(&live.front, &button.control)
    {
        click(live, input::centre(&button.control, rect)?, MouseButton::Left)?;
        if target.closed(live, None)? {
            return Ok(Some("task-bar button"));
        }
    }
    if let Some(point) = covering_close_point(&live.front, name) {
        hover(live, point)?;
        click(live, point, MouseButton::Left)?;
        if target.closed(live, None)? {
            return Ok(Some("close control"));
        }
    }
    if target.focused(&live.front, None) {
        tap(live, "Escape")?;
        if target.closed(live, None)? {
            return Ok(Some("Escape"));
        }
    }
    Err("the skills window stayed open after its toggle, close control and Escape".into())
}

fn hotkey_bar(front: &FrontRuntime) -> Option<HotkeyBar> {
    let hud = front.hud.as_ref()?;
    let options = Options::from_profile(&front.content.profile);
    let data = item_runtime::data(
        &front.content,
        &front.options.language,
        &hud.items.player,
        &hud.items.rows,
        &options,
    );
    let (visible, page, empty_slots) =
        hud.items
            .hotkey
            .assignment_state(&front.ui.windows, &hud.item_windows, &data);
    Some(HotkeyBar {
        visible,
        page,
        empty_slots,
    })
}

pub(super) fn hit_window(front: &FrontRuntime, point: CursorPosition) -> Option<&str> {
    let ui = &front.ui.windows;
    ui.window(window_at(ui, point, |_| true)?)
        .map(cs_ui::windows::UiWindow::name)
}

fn expose_skill_point(
    live: &mut Live<'_>,
    point: CursorPosition,
    assignment: &mut SkillAssignment,
) -> Result<()> {
    let skills = Window::Skills.name();
    let covering = hit_window(&live.front, point);
    if covering == Some(skills) {
        return Ok(());
    }
    if let Some(focus) = skill_frame_point(&live.front) {
        assignment.ui_actions.push(json!({
            "action": "clicked skills window frame", "covering_window": covering, "point": [focus.x, focus.y],
        }));
        hover(live, focus)?;
        click(live, focus, MouseButton::Left)?;
    }
    if let Some(name) = hit_window(&live.front, point).filter(|&name| name != skills)
        && let Some(close) = covering_close_point(&live.front, name)
    {
        assignment.ui_actions.push(json!({
            "action": "clicked covering window's close control", "covering_window": name, "point": [close.x, close.y],
        }));
        hover(live, close)?;
        click(live, close, MouseButton::Left)?;
    }
    if hit_window(&live.front, point) == Some("quest_popup") && live.front.quest_popup_open() {
        // Some helper popups sit above ordinary windows and only dismiss on their authored timer.
        assignment.ui_actions.push(json!({
            "action": "waited for the covering quest popup to dismiss", "covering_window": "quest_popup",
        }));
        live.until("the quest popup to leave the skill slot", |front| {
            hit_window(front, point) != Some("quest_popup")
        })?;
    }
    match hit_window(&live.front, point) {
        Some(name) if name == skills => Ok(()),
        other => {
            Err(format!("skills window is not reachable at the target, which is under {other:?}").into())
        }
    }
}

fn hover(live: &mut Live<'_>, point: CursorPosition) -> Result<()> {
    // Pointer routing may still consult the previous window on the frame that the cursor leaves it.
    live.front.queue_input(InputEvent::CursorMoved(point));
    live.step()
}

fn covering_close_point(front: &FrontRuntime, name: &str) -> Option<CursorPosition> {
    let ui = &front.ui.windows;
    let id = ui.named_window(name)?;
    let tree = &ui.window(id)?.tree;
    let minimize = if name == "minimap" {
        crate::hud::windows::Lookup::new(&front.content.profile, hud::WindowRole::Minimap, tree, None)
            .find(tree, "btn_minimize")
    } else {
        None
    };
    tree.visible_nodes().find_map(|(node_id, node)| {
        if node.disabled
            || !matches!(node.control, ControlState::Button(_))
            || !(["btn_close", "close"]
                .iter()
                .any(|role| node.control_id.eq_ignore_ascii_case(role))
                || minimize == Some(node_id))
        {
            return None;
        }
        let point = input::centre("window close control", node.hit.unwrap_or(node.rect)).ok()?;
        (window_at(ui, point, |_| true) == Some(id)).then_some(point)
    })
}

fn skill_frame_point(front: &FrontRuntime) -> Option<CursorPosition> {
    let skills = Window::Skills.name();
    let ui = &front.ui.windows;
    let window = ui.window(ui.named_window(skills)?)?;
    let tree = &window.tree;
    let root = tree.node(tree.root()?)?;
    let [left, top, right, bottom] = window.rect();
    let [width, height] = ui.viewport().map(|side| side as i32);
    let [left, top, right, bottom] = [left.max(0), top.max(0), right.min(width), bottom.min(height)];
    if right - left < 3 || bottom - top < 3 {
        return None;
    }
    let slots = &front.hud.as_ref()?.skill_window;
    let point = |x, y| CursorPosition {
        x: f64::from(x),
        y: f64::from(y),
    };
    let top_bottom = (left + 1..right - 1).flat_map(|x| [point(x, top + 1), point(x, bottom - 2)]);
    let sides = (top + 1..bottom - 1).flat_map(|y| [point(left + 1, y), point(right - 2, y)]);
    root.drag
        .and_then(|drag| input::centre("skills window title", drag).ok())
        .into_iter()
        .chain(top_bottom)
        .chain(sides)
        .find(|&point| {
            hit_window(front, point) == Some(skills)
                && !tree
                    .visible_nodes()
                    .any(|(_, node)| matches!(node.control, ControlState::Button(_)) && node.hit_test(point))
                && !slots
                    .visible_slots()
                    .any(|(id, _)| tree.node(id).is_some_and(|node| contains(node.rect, point)))
        })
}

fn skill_control(front: &FrontRuntime, role: &str) -> Option<[i32; 4]> {
    let ui = &front.ui.windows;
    let node = front.hud.as_ref()?.skill_control(ui, Window::Skills, role)?;
    let tree = &ui.window(ui.named_window(Window::Skills.name())?)?.tree;
    tree.is_visible(node)
        .then(|| tree.node(node).map(|node| node.rect))
        .flatten()
}

fn skill_rect(front: &FrontRuntime, skill: u32) -> Option<[i32; 4]> {
    let (node, _) = front
        .hud
        .as_ref()?
        .skill_window
        .visible_slots()
        .find(|(_, id)| *id == skill)?;
    let ui = &front.ui.windows;
    let tree = &ui.window(ui.named_window(Window::Skills.name())?)?.tree;
    skill_hit_rect(tree, node)
}

fn skill_hit_rect(tree: &cs_ui::tree::UiTree, slot: cs_ui::NodeId) -> Option<Rect> {
    let slot = tree.node(slot)?;
    // The icon can take clicks over a smaller area than its drawn rectangle.
    Some(slot.hit.unwrap_or(slot.rect))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_tst_044_skill_slot_uses_off_centre_hit_area() {
        let dir = tempfile::tempdir().unwrap();
        cs_testdata::smoke::generate(dir.path()).unwrap();
        let asset = std::fs::read(dir.path().join("ui/smoke/skills.cslayout")).unwrap();
        let layout = cs_formats::layout::read(&asset).unwrap();
        let mut tree = cs_ui::tree::UiTree::new(&layout.root, Default::default());
        let id = tree.find(["slot_0"]).unwrap();
        let slot = tree.node_mut(id).unwrap();
        slot.hit = Some([34, 36, 46, 46]);

        let drawn_centre = input::centre("slot", slot.rect).unwrap();
        assert!(!slot.icon_hit_test(drawn_centre));
        let target = input::centre("slot", skill_hit_rect(&tree, id).unwrap()).unwrap();
        assert!(tree.node(id).unwrap().icon_hit_test(target));
    }
}
