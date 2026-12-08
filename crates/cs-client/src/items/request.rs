//! Names of sequenced item requests for Q-1031 (IWN-014).

use crate::session::{m13::ClientMessage as Feature, messages::ClientMessage as World};

pub(crate) enum Request<'a> {
    World(&'a World),
    Feature(&'a Feature),
}

impl Request<'_> {
    /// Returns the sequence and message name of requests with an item reply (MSG-022 and extensions).
    pub(crate) fn reply_key(self) -> Option<(u16, &'static str)> {
        let (seq, name) = match self {
            Self::World(message) => match message {
                World::ItemMove { seq, .. } => (seq, "item_move"),
                World::ItemDestroy { seq, .. } => (seq, "item_destroy"),
                World::ItemUse { seq, .. } => (seq, "item_use"),
                World::ItemDrop { seq, .. } => (seq, "item_drop"),
                World::MoneyMove { seq, .. } => (seq, "money_move"),
                World::LootTake { seq, .. } => (seq, "loot_take"),
                World::ShopBuy { seq, .. } => (seq, "shop_buy"),
                World::ShopSell { seq, .. } => (seq, "shop_sell"),
                World::Repair { seq, .. } => (seq, "repair"),
                World::TradeOffer { seq, .. } => (seq, "trade_offer"),
                World::ServiceRequest { seq, .. } => (seq, "service_request"),
                World::SpendStatPoint { seq, .. } => (seq, "spend_stat_point"),
                World::MallRequest { seq } => (seq, "mall_request"),
                World::SealInfoRequest { seq, .. } => (seq, "seal_info_request"),
                _ => return None,
            },
            Self::Feature(message) => match message {
                Feature::StallOpen { seq } => (seq, "stall_open"),
                Feature::StallAdd { seq, .. } => (seq, "stall_add"),
                Feature::StallRemove { seq, .. } => (seq, "stall_remove"),
                Feature::StallStart { seq, .. } => (seq, "stall_start"),
                Feature::StallBrowse { seq, .. } => (seq, "stall_browse"),
                Feature::StallBuy { seq, .. } => (seq, "stall_buy"),
                Feature::MallBuy { seq, .. } => (seq, "mall_buy"),
                Feature::FormChoose { seq, .. } => (seq, "form_choose"),
                Feature::FortuneDraw { seq, .. } => (seq, "fortune_draw"),
                Feature::FortuneAccept { seq, .. } => (seq, "fortune_accept"),
                Feature::SealList { seq, .. } => (seq, "seal_list"),
                Feature::SealCharacter { seq, .. } => (seq, "seal_character"),
                Feature::UnsealCharacter { seq, .. } => (seq, "unseal_character"),
                Feature::SaleBoardQuery { seq, .. } => (seq, "sale_board_query"),
                Feature::SaleBoardRegister { seq, .. } => (seq, "sale_board_register"),
                Feature::SaleBoardRemove { seq, .. } => (seq, "sale_board_remove"),
                Feature::SaleBoardTrade { seq, .. } => (seq, "sale_board_trade"),
                _ => return None,
            },
        };
        Some((*seq, name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q1031_iwn_014_sequenced_item_request_names() {
        for (name, fields) in [
            (
                "item_move",
                "from={area=1,index=0}\nto={area=1,index=1}\nserial=1\ncount=1",
            ),
            ("item_destroy", "at={area=1,index=0}\nserial=1\ncount=1"),
            ("item_use", "at={area=1,index=0}\nserial=1"),
            ("item_drop", "at={area=1,index=0}\nserial=1\ncount=1"),
            ("money_move", "from='carried'\nto='storage'\namount=1"),
            ("loot_take", "bundle=1"),
            (
                "shop_buy",
                "npc=1\nshop=1\nitem=1\ncount=1\nprice=1\npage=0\nplace=0",
            ),
            (
                "shop_sell",
                "npc=1\nat={area=1,index=0}\nserial=1\ncount=1\nprice=1",
            ),
            ("repair", "npc=1\nat={area=1,index=0}\nserial=1\nprice=1"),
            ("trade_offer", "at={area=1,index=0}\nserial=1\ncount=1"),
            ("service_request", "npc=1\nservice=1\naction='preview'\ninputs=[]"),
            ("spend_stat_point", "stat=1\npoints=1"),
            ("mall_request", ""),
            ("seal_info_request", "serial=1"),
        ] {
            let message = toml::from_str(&format!("type='{name}'\nseq=42\n{fields}")).unwrap();
            assert_eq!(Request::World(&message).reply_key(), Some((42, name)));
        }
        for (name, fields) in [
            ("stall_open", ""),
            (
                "stall_add",
                "place=0\nat={area=1,index=0}\nserial=1\ncount=1\nprice=1",
            ),
            ("stall_remove", "place=0"),
            ("stall_start", "title='Fixture stall'"),
            ("stall_browse", "owner=1"),
            ("stall_buy", "owner=1\nplace=0\nserial=1\ncount=1\nprice=1"),
            ("mall_buy", "offer=1\nprice=1"),
            ("form_choose", "token=1\nrow=1"),
            ("fortune_draw", "token=1\npick=0"),
            ("fortune_accept", "token=1"),
            ("seal_list", "mode='seal'\nat={area=1,index=0}\nserial=1"),
            (
                "seal_character",
                "at={area=1,index=0}\nserial=1\ncharacter=1\nname='Fixture'\ncode='test'",
            ),
            ("unseal_character", "at={area=1,index=0}\nserial=1\nslot=0"),
            ("sale_board_query", "kind='buy'\npage=0\nopen=true"),
            (
                "sale_board_register",
                "kind='buy'\ntitle='Fixture'\nmemo=''\nprice=1",
            ),
            ("sale_board_remove", "kind='buy'\npost=1"),
            ("sale_board_trade", "kind='buy'\npost=1\nfee=1"),
        ] {
            let message = toml::from_str(&format!("type='{name}'\nseq=42\n{fields}")).unwrap();
            assert_eq!(Request::Feature(&message).reply_key(), Some((42, name)));
        }
        // StorageOpen is the server's reply to a menu choice, which has no sequence.
        assert_eq!(
            Request::World(&World::NpcMenuChoice {
                npc: 1,
                menu: 1,
                choice: 0
            })
            .reply_key(),
            None
        );
    }
}
