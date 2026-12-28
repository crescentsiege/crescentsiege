//! MCH-001 mall window with the shared shop controls.

use cs_formats::strings::format::Value;
use cs_profile::{ProfileValue, engine::front::MessageStyle};
use cs_ui::{UiFrame, input::NamedKey};

use crate::{
    front::FrontRuntime,
    items::moves,
    session::{
        m13::{ClientMessage as Request, MallOffer},
        messages::{ItemCode, ItemDetail, ServerMessage},
    },
};

use super::{
    field,
    merchant_ui::{
        Dialog, Effect, MALL_CONFIRM, MALL_OPEN, Merchants, Pending, REFUSAL, Ui, arguments, clicked, colour,
        fits_weight, item_name, key, listing,
    },
    string,
};

const NAME: &str = "mall";

#[derive(Debug, Default)]
pub(super) struct Mall {
    open: bool,
    pub balance: u64,
    page: u8,
    offers: Vec<MallOffer>,
    generation: u64,
}

impl Mall {
    fn last_page(&self) -> u8 {
        self.offers
            .iter()
            .map(|offer| offer.page)
            .max()
            .unwrap_or_default()
    }

    pub fn offer(&self, index: u16) -> Option<&MallOffer> {
        self.offers
            .iter()
            .find(|offer| offer.page == self.page && u16::from(offer.place) == index)
    }
}

impl Merchants {
    pub(super) fn reconcile_mall(&mut self, ui: &mut Ui<'_, '_>) {
        if !self.mall.open {
            return;
        }
        if !ui.visible(NAME) {
            self.close_mall(ui, true);
            return;
        }
        let balance = ui
            .data
            .text(
                "items.mall.balance",
                &[("balance", Value::UInt(self.mall.balance))],
            )
            .unwrap_or_default();
        if ui.control(NAME, "text_balance").is_some() {
            ui.set_text(NAME, "text_balance", balance);
            ui.set_text(NAME, "string_item_name", ui.data.carried_money(&ui.core.copy));
        } else {
            ui.set_text(NAME, "string_item_name", balance);
        }
        ui.set_text(NAME, "text_weight", ui.data.carried_weight(&ui.core.copy));
        let page = u64::from(self.mall.page) + 1;
        let pages = u64::from(self.mall.last_page()) + 1;
        ui.set_text(
            NAME,
            "string_page",
            ui.data
                .text(
                    "items.shop.page",
                    &[("page", Value::UInt(page)), ("pages", Value::UInt(pages))],
                )
                .unwrap_or_else(|| format!("{page} / {pages}")),
        );
    }

    fn close_mall(&mut self, ui: &mut Ui<'_, '_>, send: bool) {
        if !std::mem::take(&mut self.mall.open) {
            return;
        }
        if matches!(self.dialog, Some(Dialog::MallBuy(..))) {
            self.cancel_dialog(ui);
        }
        self.mall.offers.clear();
        if let Some(window) = ui.id(NAME) {
            ui.windows.hide_immediately(window);
            ui.core.set_merchant_icons(window, Default::default());
        }
        if send {
            ui.effects.push(Effect::Send(Request::MallClose));
        }
    }

    pub(super) fn observe_mall(&mut self, ui: &mut Ui<'_, '_>, message: &ServerMessage) {
        match message {
            ServerMessage::MallOpen { balance, offers } => {
                let Some(window) = ui.id(NAME) else {
                    ui.effects.push(Effect::Send(Request::MallClose));
                    return;
                };
                if matches!(self.dialog, Some(Dialog::MallBuy(..))) {
                    self.cancel_dialog(ui);
                }
                ui.core.return_hand();
                self.mall.generation = self.mall.generation.wrapping_add(1);
                self.mall.open = true;
                self.mall.page = 0;
                self.mall.balance = *balance;
                self.mall.offers.clone_from(offers);
                // IWN-062 (Q-2284): the mall has no shop ID, so only a title row without `shops` shows.
                if let Some(tree) = ui.windows.window_mut(window).map(|window| &mut window.tree) {
                    crate::items::npc::show_shop_title(ui.data.profile, tree, None);
                }
                ui.windows.show(window, false);
            }
            ServerMessage::MallBalance { balance } => self.mall.balance = *balance,
            ServerMessage::MallClosed { code, detail } => {
                self.close_mall(ui, false);
                ui.code(*code, detail.as_ref());
            }
            ServerMessage::ZoneChange { .. } => self.close_mall(ui, false),
            _ => {}
        }
    }

    pub(super) fn mall_result(
        &mut self,
        ui: &mut Ui<'_, '_>,
        pending: Pending,
        code: ItemCode,
        detail: Option<&ItemDetail>,
    ) {
        match pending {
            Pending::MallOpen if code != ItemCode::Ok => {
                let key = code
                    .name()
                    .and_then(|code| field(ui.data.profile.get("mch.mall.box_codes")?, code))
                    .and_then(string);
                if let Some(text) = key.and_then(|id| ui.data.text(id, &[])) {
                    ui.effects.push(Effect::Box(REFUSAL, text, MessageStyle::Ok));
                } else {
                    ui.code(code, detail);
                }
            }
            Pending::MallBuy(offer, generation) if code == ItemCode::Ok => {
                if self.mall.generation == generation
                    && let Some(current) = self
                        .mall
                        .offers
                        .iter_mut()
                        .find(|current| current.offer == offer.offer)
                    && let Some(left) = &mut current.left
                {
                    *left = left.saturating_sub(1);
                }
                let name = item_name(ui, offer.item);
                let value = detail
                    .map(|detail| ui.data.detail_text(detail))
                    .or_else(|| ui.data.text("items.mall.bought", &[("item", Value::Text(&name))]));
                ui.notice(value, colour(ui.data.profile, "mch.notice_colour"), false);
            }
            _ => ui.code(code, detail),
        }
    }

    pub(super) fn mall_window_input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame) -> bool {
        let Some(window) = ui.id(NAME).filter(|_| self.mall.open && ui.visible(NAME)) else {
            return false;
        };
        if clicked(frame, ui.control(NAME, "btn_close"))
            || ui.windows.focused_target() == Some(window) && key(frame, NamedKey::Escape)
        {
            if !self.busy() {
                self.close_mall(ui, true);
            }
            return true;
        }
        if self.busy() {
            return false;
        }
        let page = self.mall.page;
        // MCH-051 (Q-2462): as in the shop, `btn_page_up` is the page before and `btn_page_down` the page after.
        if clicked(frame, ui.control(NAME, "btn_page_down")) {
            self.mall.page = page.saturating_add(1).min(self.mall.last_page());
        } else if clicked(frame, ui.control(NAME, "btn_page_up")) {
            self.mall.page = page.saturating_sub(1);
        }
        if self.mall.page != page {
            ui.core.return_hand();
            return true;
        }
        false
    }

    pub(super) fn mall_purchase(&mut self, ui: &mut Ui<'_, '_>, index: u16) {
        let Some(offer) = self.mall.offer(index).cloned() else {
            return;
        };
        if !self.check_offer(ui, &offer) {
            return;
        }
        let name = item_name(ui, offer.item);
        let [item, count, price] = arguments(&name, offer.count, offer.price);
        if ui.question(
            MALL_CONFIRM,
            ui.data.text(
                "items.mall.confirm",
                &[item, count, price, ("balance", Value::UInt(self.mall.balance))],
            ),
        ) {
            self.dialog = Some(Dialog::MallBuy(offer, self.mall.generation));
        }
    }

    fn check_offer(&self, ui: &mut Ui<'_, '_>, offer: &MallOffer) -> bool {
        if offer.left == Some(0) {
            ui.line("items.mall.limit", colour(ui.data.profile, "mch.notice_colour"));
            return false;
        }
        if offer.price > self.mall.balance {
            ui.line(
                "items.mall.no_points",
                colour(ui.data.profile, "mch.notice_colour"),
            );
            return false;
        }
        if ui.data.profile.bool("mch.mall.deliver_bag").unwrap_or(true) {
            let areas = ui.core.copy.areas(&ui.data);
            let mut item = listing(offer.item, offer.count, offer.state);
            let view = ui.data.item(offer.item);
            item.durability = view
                .and_then(|view| view.get("durability_max"))
                .and_then(|value| value.as_u32())
                .unwrap_or(0);
            let timed = offer.lifetime > 0
                || view
                    .and_then(|view| view.get("lifetime"))
                    .and_then(|value| value.as_u32())
                    .is_some_and(|value| value != 0);
            let Some(destination) = moves::grant_place(&ui.data, &areas, &ui.core.copy.slots, &item, !timed)
            else {
                ui.code(ItemCode::NoSpace, None);
                return false;
            };
            if areas.iter().any(|area| area.id == destination.0 && area.weight)
                && !fits_weight(ui, offer.item, offer.count)
            {
                ui.code(ItemCode::TooHeavy, None);
                return false;
            }
        }
        true
    }

    pub(super) fn send_mall_purchase(&mut self, ui: &mut Ui<'_, '_>, offer: MallOffer, generation: u64) {
        let Some(window) = ui.id(NAME).filter(|_| self.mall.open && ui.visible(NAME)) else {
            return;
        };
        if self.busy() || generation != self.mall.generation || !self.check_offer(ui, &offer) {
            return;
        }
        let id = offer.offer;
        let price = offer.price;
        ui.request(window, Pending::MallBuy(offer, generation), |seq| {
            Request::MallBuy {
                seq,
                offer: id,
                price,
            }
        });
    }
}

impl FrontRuntime {
    pub(crate) fn open_mall(&mut self, override_question: Option<&str>, confirm: bool) {
        if self.merchant_blocked("mch.mall.blocked_by") {
            return;
        }
        if confirm {
            let profile = &self.content.profile;
            let question = override_question.or_else(|| match profile.get("mch.mall.confirm") {
                Some(ProfileValue::Str(id)) => Some(id.as_str()),
                _ => None,
            });
            if let Some(question) = question {
                let question = question.to_owned();
                self.merchant_ui(|merchants, ui| {
                    if !merchants.busy() && ui.id(NAME).is_some() {
                        ui.question(MALL_OPEN, ui.data.text(&question, &[]));
                    }
                });
                return;
            }
        }
        if self.hud.as_ref().is_some_and(|hud| !hud.items.merchants.busy()) {
            self.stop_for_merchant();
            self.merchant_ui(|_, ui| {
                if let Some(window) = ui.id(NAME).filter(|_| ui.control(NAME, "btn_close").is_some()) {
                    let seq = ui.core.sequence();
                    ui.effects
                        .push(Effect::Request(seq, Pending::MallOpen, None, window));
                }
            });
        }
    }
}
