use cs_formats::table::{KeyRef, Value as Cell};
use cs_profile::{
    ProfileValue,
    rules::{RuleType, engine_rule},
};
use cs_script::View;

use super::*;

const ROOM: &str = "Hall";
const SUBJECT: &str = "Parcel";
const BODY: &str = "For the clan";
type Action = SocialAction;

impl Session<'_> {
    pub(super) async fn social(&mut self, npc: Option<EntityId>) {
        let creation = self.number("clans.create_cost", 0);
        let symbol = self.number("clans.symbol.cost", 0);
        let reserve = self.scenario.postage_budget;
        self.money[0] = creation
            .checked_add(symbol)
            .unwrap()
            .checked_add(self.scenario.letter_money)
            .unwrap()
            .checked_add(reserve)
            .unwrap();
        self.gm
            .require_gm(self.zone, &format!("money +{} {A}", self.money[0]))
            .await;
        self.a
            .receive(self.zone, "money grant", |msg| match msg {
                ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Gm => {
                    assert_eq!(update.money, Some(self.money[0]));
                    Some(())
                }
                _ => None,
            })
            .await;
        self.check("money grant").await;
        let item_id = self.scenario.item;
        self.gm
            .require_gm(self.zone, &format!("give {item_id} 1 {A}"))
            .await;
        let (pos, item) = self
            .a
            .receive(self.zone, "item grant", |msg| match msg {
                ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Gm => {
                    update.changes.iter().find_map(|change| {
                        let item = change.inst.as_ref()?;
                        (item.item == item_id).then(|| (change.pos.clone(), item.clone()))
                    })
                }
                _ => None,
            })
            .await;
        assert_eq!(item.count, 1);
        self.check("item grant").await;
        // GM edits are published immediately and persisted by the periodic character save.
        // The clan's paid creation compares the stored inventory revision and balance.
        timeout(WAIT, async {
            loop {
                let saved = self
                    .zone
                    .server
                    .storage()
                    .load_character(self.a.id)
                    .unwrap()
                    .await
                    .unwrap()
                    .unwrap()
                    .state;
                if saved.money == self.money[0]
                    && saved.inventory.iter().any(|slot| slot.item.serial == item.serial)
                {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("GM money and item grants must persist before clan creation");

        self.create(npc, creation).await;
        self.invite().await;
        self.donate().await;
        self.symbol(symbol).await;
        let postage = self.mail(pos, &item).await;
        self.room().await;
        self.check_logs(creation, symbol, postage, &item);
    }

    async fn create(&mut self, npc: Option<EntityId>, cost: u64) {
        if let Some(npc) = npc {
            self.a.bot.interact(npc).unwrap();
            let menu = self
                .a
                .receive(self.zone, "ClanCreate NPC menu", |msg| match msg {
                    ServerMessage::NpcMenu(menu) => Some(menu.clone()),
                    _ => None,
                })
                .await;
            assert_eq!(menu.npc, npc);
            let row = self
                .content()
                .tables
                .get("npc_menus")
                .unwrap()
                .get(u32::from(menu.menu))
                .unwrap();
            let Some(Cell::List(choices)) = row.get("choices") else {
                panic!("NPC menu {} has no choices", menu.menu);
            };
            let allows_create = |choice: &Cell<'_>| {
                choice.record_fields().is_some_and(|mut fields| {
                    fields.any(|(key, val)| {
                        key == "action"
                            && matches!(
                                val,
                                Cell::Enum {
                                    name: "clan_create",
                                    ..
                                }
                            )
                    })
                })
            };
            let choice = self
                .scenario
                .choice
                .or_else(|| choices.iter().position(allows_create))
                .expect("no clan_create action in the NPC menu");
            assert!(
                choices.get(choice).is_some_and(allows_create),
                "CS_M11_EXIT_NPC_CHOICE must be clan_create"
            );
            self.a
                .bot
                .npc_menu_choice(npc, menu.menu, choice.try_into().unwrap())
                .unwrap();
            self.a
                .receive(self.zone, "ClanCreateOpen", |msg| {
                    matches!(msg, ServerMessage::ClanCreateOpen(_)).then_some(())
                })
                .await;
            self.check("ClanCreateOpen").await;
        }
        let start = self.a.trace.len();
        let b_start = self.b.trace.len();
        let name = self.scenario.clan.clone();
        if npc.is_some() {
            self.a.bot.clan_create(ClanCreate { name }).unwrap();
        } else {
            self.a.bot.confirm_social_clan_create(name).unwrap();
        }
        assert_eq!(
            self.a.result(self.zone, Action::ClanCreate).await.amount,
            Some(cost)
        );
        self.money[0] -= cost;
        let clan = self.a.trace[start..]
            .iter()
            .find_map(|msg| match msg {
                ServerMessage::ClanInfo(info) => info.clan.as_ref(),
                _ => None,
            })
            .expect("ClanInfo before create result");
        assert_eq!(
            (
                clan.name.as_str(),
                clan.nation,
                clan.members,
                clan.ranking,
                clan.points
            ),
            (self.scenario.clan.as_str(), self.scenario.nation, 1, 0, 0)
        );
        self.clan = Some(clan.id);
        self.check("clan creation").await;
        let expected = if cost > 0 {
            vec!["payment", "info", "relations", "tag", "result"]
        } else {
            vec!["info", "relations", "tag", "result"]
        };
        order(&self.a.trace[start..], &expected, "creation");
        if cost > 0 {
            payment(&self.a.trace[start..], InventoryReason::Clan, self.money[0]);
        }
        let tag = observed_tag(&self.b.trace[b_start..], self.a.entity);
        let clan = tag.clan.as_ref().unwrap();
        assert_eq!(
            (clan.id, clan.name.as_str(), clan.symbol),
            (self.clan.unwrap(), self.scenario.clan.as_str(), 0)
        );
    }

    async fn invite(&mut self) {
        let a_start = self.a.trace.len();
        let b_start = self.b.trace.len();
        self.a
            .bot
            .clan_invite(ClanInvite {
                target: self.b.entity,
            })
            .unwrap();
        let invite = self
            .b
            .receive(self.zone, "ClanInvited", |msg| match msg {
                ServerMessage::ClanInvited(invite) => Some(invite.clone()),
                _ => None,
            })
            .await;
        assert_eq!(
            (invite.clan.as_str(), invite.inviter.as_str()),
            (self.scenario.clan.as_str(), A)
        );
        self.check("pending invite").await;
        order(&self.a.trace[a_start..], &[], "invite stays pending");
        order(&self.b.trace[b_start..], &["invited"], "invite notification");
        let a_start = self.a.trace.len();
        let b_start = self.b.trace.len();
        self.b
            .bot
            .clan_invite_answer(ClanInviteAnswer {
                invite: invite.invite,
                accept: true,
            })
            .unwrap();
        self.b.result(self.zone, Action::ClanJoin).await;
        assert_eq!(
            self.a.result(self.zone, Action::ClanInvite).await.name.as_deref(),
            Some(B)
        );
        self.check("invite accepted").await;
        order(
            &self.a.trace[a_start..],
            &["joined", "tag", "result"],
            "inviter connection",
        );
        order(
            &self.b.trace[b_start..],
            &["info", "relations", "result", "joined", "tag"],
            "joiner connection",
        );
        assert_eq!(
            observed_tag(&self.a.trace[a_start..], self.b.entity)
                .clan
                .as_ref()
                .unwrap()
                .id,
            self.clan.unwrap()
        );
    }

    async fn enable(&mut self, feature: &str) {
        let (tier, _, _) = self.clan_standing();
        let tiers: Vec<_> = self
            .content()
            .tables
            .get("clan_tiers")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| {
                let KeyRef::U32(id) = row.key() else { return None };
                let Some(Cell::Flags(flags)) = row.get("features") else {
                    return None;
                };
                flags.names().any(|name| name == feature).then_some(id)
            })
            .collect();
        if !self.content().tables.contains_key("clan_tiers") || tiers.contains(&u32::from(tier)) {
            return;
        }
        let needed = tiers
            .first()
            .unwrap_or_else(|| panic!("no tier enables {feature}"));
        let command = format!("clan tier {} {needed}", self.scenario.clan);
        self.gm.require_gm(self.zone, &command).await;
        assert_eq!(u32::from(self.clan_standing().0), *needed, "{command}");
        self.check("clan tier").await;
    }

    async fn donate(&mut self) {
        self.enable("donate").await;
        let amount = self.number("clans.donate_min_counter", 0).max(1);
        let (take, add) = if self.scenario.synthetic {
            (amount - 1, amount * 2 + 2)
        } else if self.rules.is_scripted("clan_donation") {
            let Value::View(view) = self.zone.view(&self.b).await else {
                panic!("expected B's live character view");
            };
            let counter = self.content().profile.str("clans.points_counter").unwrap();
            let view = Value::View(View::new(
                view.fields()
                    .filter(|(key, _)| !matches!(*key, "counters" | "points"))
                    .map(|(name, value)| (name, value.clone()))
                    .chain([
                        ("counters", Value::map([(counter, int(self.counter))])),
                        ("points", int(self.counter)),
                    ]),
            ));
            let clan = self.clan_rule_input(None);
            let output = self.rules.evaluate("clan_donation", &[view, clan, int(amount)]);
            (uint(&output, "take"), uint(&output, "add"))
        } else {
            (amount, amount)
        };
        let start = self.b.trace.len();
        self.b.bot.clan_donate(ClanDonate { amount }).unwrap();
        assert_eq!(
            self.b.result(self.zone, Action::ClanDonate).await.amount,
            Some(add)
        );
        self.counter -= take;
        self.points += add;
        self.check("donation").await;
        if self.scenario.synthetic {
            assert_eq!(
                self.clan_standing().0,
                5,
                "donation regrades to a tier without donate"
            );
        }
        order(&self.b.trace[start..], &["points", "result"], "donation");
        let points = self.b.trace[start..]
            .iter()
            .find_map(|msg| match msg {
                ServerMessage::ClanPoints(points) => Some(points),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (points.ok, points.counter, points.points, points.method),
            (true, self.counter, self.points, ClanMethod::Free)
        );
        let donated: [u8; 8] = self
            .db
            .query_row(
                "SELECT donated FROM clan_members WHERE character = ?",
                [self.b.id.0 as i64],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(u64::from_be_bytes(donated), take);
    }

    async fn symbol(&mut self, cost: u64) {
        self.enable("symbol").await;
        let dimensions: Vec<u8> = self.content().profile.list("clans.symbol.size").map_or_else(
            || vec![32, 32],
            |values| {
                values
                    .iter()
                    .map(|value| match value {
                        ProfileValue::Int(axis) => (*axis).try_into().unwrap(),
                        _ => unreachable!(),
                    })
                    .collect()
            },
        );
        let [width, height]: [u8; 2] = dimensions.try_into().unwrap();
        let raw: Vec<u8> = (0..usize::from(width) * usize::from(height))
            .flat_map(|i| [23_u8.wrapping_add(i as u8), 147, 219, [0, 127, 128, 255][i % 4]])
            .collect();
        let mut pixels = raw.clone();
        if self.content().profile.str("clans.symbol.pixel_format") == Some("a1r5g5b5") {
            for rgba in pixels.as_chunks_mut::<4>().0 {
                if rgba[3] < 128 {
                    rgba.fill(0);
                } else {
                    for channel in &mut rgba[..3] {
                        *channel = (*channel / 8) * 8 + *channel / 32;
                    }
                    rgba[3] = 255;
                }
            }
        }

        let start = self.a.trace.len();
        self.a.bot.symbol_check().unwrap();
        let check = self
            .a
            .receive(self.zone, "SymbolAllowed", |msg| match msg {
                ServerMessage::SymbolAllowed(check) => Some(check.clone()),
                _ => None,
            })
            .await;
        assert_eq!((check.code, check.version, check.cost), (SocialCode::Ok, 0, cost));
        self.check("symbol check").await;
        order(&self.a.trace[start..], &["allowed"], "symbol check");
        let a_start = self.a.trace.len();
        let b_start = self.b.trace.len();
        self.a
            .bot
            .symbol_upload(SymbolUpload {
                width,
                height,
                pixels: raw,
            })
            .unwrap();
        assert_eq!(
            self.a.result(self.zone, Action::SymbolUpload).await.amount,
            Some(cost)
        );
        self.money[0] -= cost;
        self.check("symbol registration").await;
        let expected = if cost > 0 {
            vec!["payment", "info", "tag", "tag", "symbol", "result"]
        } else {
            vec!["info", "tag", "tag", "symbol", "result"]
        };
        order(&self.a.trace[a_start..], &expected, "symbol registration");
        if cost > 0 {
            payment(&self.a.trace[a_start..], InventoryReason::Clan, self.money[0]);
        }
        assert_eq!(
            observed_tag(&self.b.trace[b_start..], self.a.entity)
                .clan
                .as_ref()
                .unwrap()
                .symbol,
            1
        );
        let clan = self.clan.unwrap();
        let start = self.b.trace.len();
        self.b
            .bot
            .symbol_request(SymbolRequest { clans: vec![clan] })
            .unwrap();
        let received = self
            .b
            .receive(self.zone, "ClanSymbol", |msg| match msg {
                ServerMessage::ClanSymbol(symbol) => Some(symbol.clone()),
                _ => None,
            })
            .await;
        assert_eq!(
            (
                received.clan,
                received.version,
                received.width,
                received.height,
                received.pixels
            ),
            (clan, 1, width, height, pixels)
        );
        self.check("symbol distribution").await;
        order(&self.b.trace[start..], &["pixels"], "symbol data reply");
    }

    async fn mail(&mut self, pos: Pos, item: &ItemInst) -> u64 {
        let coins = self.scenario.letter_money;
        assert!(coins > 0);
        let postage = if self.scenario.synthetic {
            coins / 4 + 7
        } else if self.rules.is_scripted("mail_postage") {
            let view = self.zone.view(&self.a).await;
            let signature = engine_rule("mail_postage").unwrap();
            let RuleType::Record { fields } = &signature.inputs[0].ty else {
                unreachable!()
            };
            let character = Value::record(
                fields
                    .iter()
                    .filter_map(|field| Some((field.name.as_str(), view.field(&field.name)?))),
            );
            uint(
                &self
                    .rules
                    .evaluate("mail_postage", &[character, int(coins), Value::Bool(true)]),
                "postage",
            )
        } else {
            ["mail.postage.letter", "mail.postage.money", "mail.postage.item"]
                .into_iter()
                .map(|key| self.number(key, 0))
                .max()
                .unwrap()
        };
        let a_start = self.a.trace.len();
        let b_start = self.b.trace.len();
        self.a
            .bot
            .mail_send(MailSend {
                to: B.into(),
                subject: SUBJECT.into(),
                text: BODY.into(),
                money: coins,
                postage,
                item: Some(MailAttachment {
                    pos: pos.clone(),
                    count: 1,
                }),
            })
            .unwrap();
        self.a.result(self.zone, Action::MailSend).await;
        let notify = self
            .b
            .receive(self.zone, "arriving letter", |msg| match msg {
                ServerMessage::MailNotify(notify) if notify.arrived => Some(notify.clone()),
                _ => None,
            })
            .await;
        assert_eq!((notify.unread, notify.letters), (1, 1));
        self.money[0] -= coins + postage;
        self.check("mail sent").await;
        let sent = &self.a.trace[a_start..];
        order(sent, &["payment", "result"], "mail send");
        assert!(
            payment(sent, InventoryReason::Mail, self.money[0])
                .changes
                .iter()
                .any(|change| change.pos == pos && change.inst.is_none())
        );
        order(&self.b.trace[b_start..], &["notify"], "mail arrival");

        let start = self.b.trace.len();
        self.b.bot.mail_list_request().unwrap();
        let list = self
            .b
            .receive(self.zone, "mailbox", |msg| match msg {
                ServerMessage::MailList(list) => Some(list.clone()),
                _ => None,
            })
            .await;
        let [head] = list.letters.as_slice() else {
            panic!("expected one letter: {list:?}")
        };
        assert_eq!(
            (
                head.kind,
                head.from.as_str(),
                head.subject.as_str(),
                head.money,
                head.read
            ),
            (LetterKind::Player, A, SUBJECT, coins, false)
        );
        assert!(head.sent > 0 && head.expires > head.sent);
        let id = head.id;
        self.check("mailbox").await;
        order(&self.b.trace[start..], &["mailbox"], "mailbox data reply");
        let start = self.b.trace.len();
        self.b.bot.mail_read(MailRead { id }).unwrap();
        let body = self
            .b
            .receive(self.zone, "MailBody", |msg| match msg {
                ServerMessage::MailBody(body) => Some(body.clone()),
                _ => None,
            })
            .await;
        assert_eq!((body.id, body.text.as_str()), (id, BODY));
        assert_eq!(body.item.as_ref(), Some(item));
        self.check("mail read").await;
        order(&self.b.trace[start..], &["body", "notify"], "mail read");
        assert!(
            self.db
                .query_row("SELECT read FROM letters WHERE id = ?", [id as i64], |row| row
                    .get::<_, bool>(
                    0
                ))
                .unwrap()
        );

        let start = self.b.trace.len();
        self.b.bot.mail_take(MailTake { id }).unwrap();
        let result = self.b.result(self.zone, Action::MailTake).await;
        let delete = self
            .content()
            .profile
            .bool("mail.delete_when_empty")
            .unwrap_or(true);
        assert_eq!(result.ids, if delete { vec![id] } else { Vec::new() });
        self.money[1] += coins;
        self.check("mail taken").await;
        let taken = &self.b.trace[start..];
        order(taken, &["payment", "notify", "result"], "mail take");
        assert!(
            payment(taken, InventoryReason::Mail, self.money[1])
                .changes
                .iter()
                .any(|change| change.inst.as_ref() == Some(item))
        );
        postage
    }

    async fn room(&mut self) {
        let password = (self.scenario.seed % 10).to_string();
        let a_start = self.a.trace.len();
        let b_start = self.b.trace.len();
        self.a
            .bot
            .room_create(RoomCreate {
                name: ROOM.into(),
                limit: 2,
                password: password.clone(),
            })
            .unwrap();
        self.a.result(self.zone, Action::RoomCreate).await;
        self.check("room created").await;
        order(
            &self.a.trace[a_start..],
            &["room", "tag", "result"],
            "room creation",
        );
        let room = room_state(&self.a.trace[a_start..]);
        assert_eq!(
            (
                room.name.as_str(),
                room.owner.as_str(),
                room.owner_id,
                room.limit,
                room.locked
            ),
            (ROOM, A, self.a.entity, 2, true)
        );
        assert_eq!(room.members, [A]);
        let tag = observed_tag(&self.b.trace[b_start..], self.a.entity)
            .room
            .as_ref()
            .unwrap();
        assert_eq!(
            (tag.room, tag.title.as_str(), tag.locked),
            (room.room, ROOM, true)
        );

        let a_start = self.a.trace.len();
        let b_start = self.b.trace.len();
        self.b
            .bot
            .room_enter(RoomEnter {
                owner: self.a.entity,
                password,
            })
            .unwrap();
        self.b.result(self.zone, Action::RoomEnter).await;
        self.check("room entered").await;
        order(&self.b.trace[b_start..], &["room", "result"], "room enter");
        order(
            &self.a.trace[a_start..],
            &["room joined"],
            "room join notification",
        );
        let state = room_state(&self.b.trace[b_start..]);
        assert_eq!(state.members, [A, B]);

        for speaker in [A, B] {
            let a_start = self.a.trace.len();
            let b_start = self.b.trace.len();
            let peer = if speaker == A { &mut self.a } else { &mut self.b };
            let line = if speaker == A { "Hi" } else { "Hello" };
            peer.bot.room_say(RoomSay { text: line.into() }).unwrap();
            peer.result(self.zone, Action::RoomSay).await;
            self.check("room line").await;
            for (peer, start) in [(&self.a, a_start), (&self.b, b_start)] {
                let names: &[&str] = if peer.name == speaker {
                    &["line", "result"]
                } else {
                    &["line"]
                };
                order(&peer.trace[start..], names, "room speech");
                assert!(peer.trace[start..].iter().any(|msg| {
                    matches!(msg, ServerMessage::RoomLine(msg) if (msg.from.as_str(), msg.text.as_str()) == (speaker, line))
                }));
            }
        }

        let a_start = self.a.trace.len();
        let b_start = self.b.trace.len();
        self.b.bot.room_leave().unwrap();
        self.b.result(self.zone, Action::RoomLeave).await;
        self.check("room left").await;
        order(
            &self.a.trace[a_start..],
            &["room left"],
            "room leave notification",
        );
        order(&self.b.trace[b_start..], &["result"], "room leave");
    }

    fn check_logs(&self, creation: u64, symbol: u64, postage: u64, item: &ItemInst) {
        let mut statement = self
            .db
            .prepare(
                "SELECT kind, item, serial, count, from_character, to_character, zone, money
             FROM item_log WHERE kind IN ('clan', 'mail') ORDER BY id",
            )
            .unwrap();
        let rows: Vec<_> = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<u32>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<u32>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, u16>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let a = Some(self.a.id.0 as i64);
        let b = Some(self.b.id.0 as i64);
        let zone = self.zone.id;
        let item_id = Some(item.item);
        let serial = Some(item.serial as i64);
        let count = Some(1);
        let coins = self.scenario.letter_money as i64;
        let mut expected: Vec<_> = [creation, symbol]
            .into_iter()
            .filter(|&cost| cost != 0)
            .map(|cost| ("clan".into(), None, None, None, a, None, zone, cost as i64))
            .collect();
        expected.push(("mail".into(), item_id, serial, count, a, b, zone, coins));
        if postage > 0 {
            expected.push(("mail".into(), None, None, None, a, None, zone, postage as i64));
        }
        expected.push(("mail".into(), item_id, serial, count, None, b, zone, coins));
        assert_eq!(rows, expected, "ISV-110 clan and mail ledger");
    }

    pub(super) fn clan_standing(&self) -> (u8, u8, u16) {
        self.db
            .query_row(
                "SELECT tier, grade, ranking FROM clans WHERE id = ?",
                [self.clan.unwrap()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    }

    pub(super) fn clan_rule_input(&self, standing: Option<(u8, u8, u16)>) -> Value {
        let id = self.clan.unwrap();
        let (tier, grade, ranking) = standing.unwrap_or_else(|| self.clan_standing());
        let created: i64 = self
            .db
            .query_row("SELECT created FROM clans WHERE id = ?", [id], |row| row.get(0))
            .unwrap();
        let max = self
            .content()
            .tables
            .get("clan_tiers")
            .and_then(|table| table.get(u32::from(tier)))
            .and_then(|row| match row.get("member_max") {
                Some(Cell::UInt(value)) => Some(value),
                _ => None,
            })
            .unwrap_or_else(|| self.number("clans.member_max", 50));
        Value::record([
            ("id", Value::Int(id.into())),
            ("name", Value::str(&self.scenario.clan)),
            ("chief", Value::Str(self.a.id.0.to_string())),
            ("nation", Value::Int(self.scenario.nation.into())),
            ("tier", Value::Int(tier.into())),
            ("grade", Value::Int(grade.into())),
            ("ranking", Value::Int(ranking.into())),
            ("points", int(self.points)),
            ("members", Value::Int(2)),
            ("member_max", int(max)),
            ("created", Value::Int(created)),
            ("wins", Value::Int(0)),
            ("losses", Value::Int(0)),
            ("alliance", Value::Int(0)),
        ])
    }
}

pub(super) fn int(n: u64) -> Value {
    Value::Int(n.min(cs_script::MAX_SAFE_INTEGER as u64) as i64)
}

fn observed_tag(trace: &[ServerMessage], entity: EntityId) -> &SocialTag {
    trace
        .iter()
        .rev()
        .find_map(|msg| match msg {
            ServerMessage::EntitySocial(tag) if tag.id == entity => Some(&tag.social),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing EntitySocial for {entity}: {trace:?}"))
}

fn room_state(trace: &[ServerMessage]) -> &RoomState {
    trace
        .iter()
        .find_map(|msg| match msg {
            ServerMessage::RoomState(state) => Some(state),
            _ => None,
        })
        .unwrap()
}

fn payment(trace: &[ServerMessage], reason: InventoryReason, money: u64) -> &InventoryUpdate {
    let update = trace
        .iter()
        .find_map(|msg| match msg {
            ServerMessage::InventoryUpdate(update) => Some(update),
            _ => None,
        })
        .expect("payment before result");
    assert_eq!((update.reason, update.money), (reason, Some(money)));
    update
}

fn order(trace: &[ServerMessage], expected: &[&str], step: &str) {
    let names: Vec<_> = trace
        .iter()
        .filter_map(|msg| match msg {
            ServerMessage::InventoryUpdate(_) => Some("payment"),
            ServerMessage::ClanInfo(_) => Some("info"),
            ServerMessage::ClanRelations(_) => Some("relations"),
            ServerMessage::ClanInvited(_) => Some("invited"),
            ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Joined => Some("joined"),
            ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Symbol => Some("symbol"),
            ServerMessage::ClanPoints(_) => Some("points"),
            ServerMessage::EntitySocial(_) => Some("tag"),
            ServerMessage::SymbolAllowed(_) => Some("allowed"),
            ServerMessage::ClanSymbol(_) => Some("pixels"),
            ServerMessage::SocialResult(_) => Some("result"),
            ServerMessage::MailNotify(_) => Some("notify"),
            ServerMessage::MailList(_) => Some("mailbox"),
            ServerMessage::MailBody(_) => Some("body"),
            ServerMessage::RoomState(_) => Some("room"),
            ServerMessage::RoomEvent(event) if event.kind == RoomEventKind::Joined => Some("room joined"),
            ServerMessage::RoomEvent(event) if event.kind == RoomEventKind::Left => Some("room left"),
            ServerMessage::RoomLine(_) => Some("line"),
            _ => None,
        })
        .filter(|name| expected.contains(name) || matches!(*name, "result" | "payment"))
        .collect();
    assert_eq!(names, expected, "{step} CSS-143 order: {trace:?}");
}
