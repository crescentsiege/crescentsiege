use cs_script::Value;
use p::{ElectionOp as Election, SiegeOp as Siege, TreasuryOp as Treasury, WkcCode as Code};

use crate::m8_exit::rules::{Rules, unsigned};

use super::*;
use scenario::{Action, int, number, rows};

fn action(name: &str) -> Action<'_> {
    Action {
        name,
        arg: None,
        through: None,
    }
}

pub(super) fn election_npc(realm: &Realm) -> Option<Npc> {
    scenario::npc(
        realm.content(),
        action("election"),
        realm.scenario.env.get("ELECTION_NPC"),
        |_| true,
        None,
        Some(realm.scenario.start[0]),
    )
}

async fn elect(
    realm: &Realm,
    bot: &mut Bot,
    npc: p::EntityId,
    op: Election,
    name: Option<&str>,
    text: Option<&str>,
    code: Code,
) {
    let response = bot
        .send(
            realm,
            "election reply",
            C::ElectionRequest(p::ElectionRequest {
                npc,
                op,
                name: name.map(str::to_owned),
                text: text.map(str::to_owned),
            }),
            |msg| matches!(msg, S::ElectionReply(reply) if reply.op == op),
        )
        .await;
    let S::ElectionReply(reply) = response else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "election {op:?}");
}

async fn ruler_window(
    realm: &Realm,
    guide: &mut Bot,
    bot: &mut Bot,
    npc: &Npc,
    window: p::RulerWindow,
) -> p::RulerOpen {
    let (id, S::RulerOpen(open)) = realm
        .interact(
            guide,
            bot,
            npc,
            "ruler window",
            |msg| matches!(msg, S::RulerOpen(open) if open.window == window),
        )
        .await
    else {
        unreachable!()
    };
    assert_eq!(open.npc, id);
    open
}

fn shop_base(content: &ContentBundle, shop: u32, entry: &p::ShopEntry) -> Option<u64> {
    rows(content, "shop_items")
        .find(|row| {
            number(*row, "shop") == Some(shop)
                && number(*row, "page") == Some(entry.page)
                && number(*row, "place") == Some(entry.place)
                && number(*row, "item") == Some(entry.item)
        })
        .and_then(|row| number(row, "price"))
        .or_else(|| {
            content
                .tables
                .get("items")?
                .get(entry.item)
                .and_then(|row| number(row, "price"))
        })
}

async fn buy(
    realm: &Realm,
    guide: &mut Bot,
    shopper: &mut Bot,
    npc: &Npc,
    kind: &str,
    rate: u8,
    share: u8,
) -> u64 {
    let rules = Rules::load(realm.content());
    let watchers = ["shop_tax", "buy_price"]
        .into_iter()
        .filter(|rule| rules.is_scripted(rule))
        .map(str::to_owned)
        .collect();
    realm.command(npc.zone, Cmd::WatchRuleInputs(watchers)).await;
    let (entity, S::ShopOpen(quote)) = realm
        .interact(guide, shopper, npc, "taxable shop", |msg| {
            matches!(msg, S::ShopOpen(_))
        })
        .await
    else {
        unreachable!()
    };
    let Reply::RuleInputs(calls) = realm.command(npc.zone, Cmd::TakeRuleInputs).await else {
        unreachable!()
    };
    let tax_percent = if rules.is_scripted("shop_tax") {
        let [args] = calls["shop_tax"].as_slice() else {
            panic!("expected one shop_tax call for the quote")
        };
        assert_eq!(args[2].field("kind").unwrap().as_str(), Some(kind));
        assert_eq!(args[2].field("rate").unwrap().as_int(), Some(rate.into()));
        i16::try_from(rules.evaluate("shop_tax", args).as_int().unwrap()).unwrap()
    } else {
        i16::from(rate)
    };
    assert_eq!(quote.tax_percent, tax_percent, "shop {} tax percent", quote.shop);
    let price_calls = rules.is_scripted("buy_price").then(|| {
        let calls = &calls["buy_price"];
        assert_eq!(calls.len(), quote.entries.len(), "buy_price calls for the quote");
        calls
    });
    let money = realm.state(shopper).await.money;
    let (entry, count, tax) = quote
        .entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let (base, expected) = if let Some(calls) = price_calls {
                let args = &calls[index];
                let listing = &args[2];
                assert_eq!(listing.field("item").unwrap().as_int(), Some(entry.item.into()));
                assert_eq!(listing.field("page").unwrap().as_int(), Some(entry.page.into()));
                assert_eq!(listing.field("place").unwrap().as_int(), Some(entry.place.into()));
                assert_eq!(args[3].as_int(), Some(tax_percent.into()));
                let expected = unsigned(rules.evaluate("buy_price", args));
                let mut untaxed = args.clone();
                untaxed[3] = Value::Int(0);
                (unsigned(rules.evaluate("buy_price", &untaxed)), expected)
            } else {
                let base = shop_base(realm.content(), quote.shop, entry)?;
                let factor = u128::try_from(i32::from(tax_percent) + 100).unwrap();
                (base, u64::try_from(u128::from(base) * factor / 100).unwrap())
            };
            assert_eq!(entry.price, expected, "shop {} quote price", quote.shop);
            let tax = entry.price.checked_sub(base)?;
            if tax == 0 {
                return None;
            }
            let wanted = if share == 0 {
                1
            } else {
                100_u64.div_ceil(tax * u64::from(share))
            };
            let stack = realm
                .content()
                .tables
                .get("items")
                .and_then(|table| table.get(entry.item))
                .and_then(|row| number::<u32>(row, "stack_max"))
                .unwrap_or(1)
                .max(1);
            let available = entry.stock.unwrap_or(u32::MAX).min(stack);
            let count = wanted.min(u64::from(available)).min(money / entry.price);
            (count != 0).then_some((entry, count.try_into().unwrap(), tax * count))
        })
        .max_by_key(|(_, _, tax)| *tax)
        .unwrap_or_else(|| panic!("shop {} cannot stage a taxable purchase", quote.shop));
    println!(
        "T-WAR-16 {} shop {}, zone {}, NPC template {}, item {}",
        realm.label, quote.shop, npc.zone, npc.template, entry.item
    );
    let reply = shopper
        .send(
            realm,
            "taxable purchase",
            C::ShopBuy(p::ShopBuy {
                seq: 1,
                npc: entity,
                shop: quote.shop,
                item: entry.item,
                count,
                to: None,
                price: entry.price,
                page: entry.page,
                place: entry.place,
            }),
            |msg| matches!(msg, S::ItemResult(reply) if reply.seq == 1),
        )
        .await;
    let S::ItemResult(reply) = reply else {
        unreachable!()
    };
    assert_eq!(reply.code, p::ItemCode::Ok, "shop {} buy reply", quote.shop);
    assert_eq!(
        realm.state(shopper).await.money,
        money - entry.price * u64::from(count),
        "purchase debit"
    );
    tax
}

pub(super) async fn ruler(realm: &Realm, guide: &mut Bot, bots: &mut [Bot], npc: Option<Npc>) -> bool {
    let Some(election) = npc else {
        skip(realm.label, "ruler", "no NPC template offers election");
        return false;
    };
    let [nation, _] = realm.scenario.nations;
    let env = realm.scenario.env;
    let title: u16 = int(realm.content(), "ruler.title");
    env.check("RULER_TITLE", title);
    env.check("RULER_ITEM", int::<u32>(realm.content(), "ruler.item"));
    env.check("VOTE_LEVEL", int::<u16>(realm.content(), "ruler.vote_min_level"));
    let ruler = 2;
    guide.peer.gm(&format!("election start {nation}")).await;
    let id = ruler_window(realm, guide, &mut bots[0], &election, p::RulerWindow::Election)
        .await
        .npc;
    for bot in &mut bots[1..4] {
        let open = ruler_window(realm, guide, bot, &election, p::RulerWindow::Election).await;
        assert_eq!(open.npc, id);
    }
    elect(
        realm,
        &mut bots[0],
        id,
        Election::Nominate,
        Some(NAMES[ruler]),
        None,
        Code::Ok,
    )
    .await;
    elect(
        realm,
        &mut bots[ruler],
        id,
        Election::PostPlan,
        None,
        Some("A plan"),
        Code::Ok,
    )
    .await;
    guide.peer.gm(&format!("election end {nation}")).await;
    for index in [0, 1, 3] {
        elect(
            realm,
            &mut bots[index],
            id,
            Election::Vote,
            Some(NAMES[ruler]),
            None,
            Code::Ok,
        )
        .await;
    }
    elect(
        realm,
        &mut bots[0],
        id,
        Election::Vote,
        Some(NAMES[ruler]),
        None,
        Code::Already,
    )
    .await;
    guide.peer.gm(&format!("election end {nation}")).await;
    let entity = bots[ruler].entity;
    let standing = bots[0].peer.until("elected standing", |msg|
        matches!(msg, S::EntityStanding(update) if update.id == entity && update.standing.title == title)).await;
    assert!(matches!(standing, S::EntityStanding(_)));
    println!(
        "T-WAR-16 {} ruler nation {nation}, election NPC template {}, title {title} passed",
        realm.label, election.template
    );
    ruler_tax(realm, guide, bots, ruler).await;
    const ORDER: &str = "A royal order";
    let command = p::RulerCommandKind::RoyalOrder;
    let S::RulerCommandResult(reply) = bots[ruler]
        .send(
            realm,
            "royal order",
            C::RulerCommand(p::RulerCommand {
                command,
                rate: None,
                amount: None,
                weather: None,
                name: None,
                text: Some(ORDER.into()),
            }),
            |msg| matches!(msg, S::RulerCommandResult(reply) if reply.command == command),
        )
        .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, Code::Ok);
    if let Some(notice) = realm
        .scenario
        .war
        .as_ref()
        .and_then(|war| war.notices.get("royal_order"))
    {
        let S::Notice(packet) = bots[0]
            .peer
            .until(
                "royal order notice",
                |msg| matches!(msg, S::Notice(packet) if packet.text.as_deref() == Some(notice.text())),
            )
            .await
        else {
            unreachable!()
        };
        assert!(packet.literal.as_deref() == Some(ORDER), "royal order text");
        assert_eq!(
            packet.args.last(),
            Some(&war::nation_arg(realm, nation)),
            "royal order nation argument"
        );
    }
    true
}

async fn ruler_tax(realm: &Realm, guide: &mut Bot, bots: &mut [Bot], ruler: usize) {
    let [nation, _] = realm.scenario.nations;
    let env = realm.scenario.env;
    let xyz = env.points("TREASURY_XYZ").map(|points| points[0]);
    let Some(treasury) = scenario::npc(
        realm.content(),
        action("treasury"),
        env.list("TREASURY_NPCS").map(|ids| ids[0]),
        |_| true,
        xyz,
        Some(realm.scenario.start[0]),
    ) else {
        skip(realm.label, "treasury", "no NPC template offers treasury");
        return;
    };
    let first = ruler_window(
        realm,
        guide,
        &mut bots[ruler],
        &treasury,
        p::RulerWindow::Treasury,
    )
    .await;
    assert!(
        first.is_ruler && first.ruler.as_deref() == Some(NAMES[ruler]),
        "treasury ruler identity"
    );
    let rate = env
        .get("TAX_RATE")
        .unwrap_or_else(|| int(realm.content(), "ruler.tax_max"));
    let share = int::<u8>(realm.content(), "ruler.fund_share");
    env.check("FUND_SHARE", share);
    let reply = bots[ruler]
        .send(
            realm,
            "treasury set rate",
            C::TreasuryRequest(p::TreasuryRequest {
                npc: first.npc,
                op: Treasury::SetRate,
                rate: Some(rate),
                text: None,
            }),
            |msg| matches!(msg, S::TreasuryReply(reply) if reply.op == Treasury::SetRate),
        )
        .await;
    let S::TreasuryReply(reply) = reply else {
        unreachable!()
    };
    assert_eq!(reply.code, Code::Ok);
    let requested_zone = env.list::<ZoneId>("TAX_ZONES").map(|ids| ids[0]);
    let shop_id = env.list("NATIONAL_SHOPS").map(|ids| ids[0]);
    let vendor = scenario::npc(
        realm.content(),
        Action {
            arg: shop_id,
            ..action("shop")
        },
        env.list("NATIONAL_VENDOR_NPCS").map(|ids| ids[0]),
        |zone| {
            requested_zone.is_none_or(|id| id == zone)
                && rows(realm.content(), "zones")
                    .any(|row| number(row, "id") == Some(zone) && number(row, "tax_nation") == Some(nation))
        },
        None,
        None,
    );
    if let Some(vendor) = vendor {
        let tax = buy(realm, guide, &mut bots[3], &vendor, "nation", rate, share).await;
        let fund = tax * u64::from(share) / 100;
        if share != 0 && fund == 0 {
            println!(
                "T-WAR-16 {} national shop fund share rounded to zero",
                realm.label
            );
        }
        let after = ruler_window(
            realm,
            guide,
            &mut bots[ruler],
            &treasury,
            p::RulerWindow::Treasury,
        )
        .await;
        assert_eq!(after.fund, Some(first.fund.unwrap() + fund), "WAR-094 fund");
        assert_eq!(
            after.treasury,
            Some(first.treasury.unwrap() + tax - fund),
            "WAR-094 treasury"
        );
        println!(
            "T-WAR-16 {} treasury NPC template {} passed",
            realm.label, treasury.template
        );
    } else {
        skip(
            realm.label,
            "national shop purchase",
            "no NPC action shop in a nation-taxed zone",
        );
    }
}

async fn siege_ask(realm: &Realm, bot: &mut Bot, req: p::SiegeRequest) -> p::SiegeReply {
    let op = req.op;
    let S::SiegeReply(reply) = bot
        .send(
            realm,
            "siege reply",
            C::SiegeRequest(req),
            |msg| matches!(msg, S::SiegeReply(row) if row.op == op),
        )
        .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, Code::Ok, "castle {} {op:?}", reply.castle);
    reply
}

async fn castle_state(realm: &Realm, id: u8) -> cs_storage::castles::Castle {
    realm
        .server
        .storage()
        .castles(WORLD)
        .unwrap()
        .await
        .unwrap()
        .into_iter()
        .find(|castle| castle.id == id)
        .expect("missing durable castle")
}

pub(super) async fn siege(realm: &Realm, guide: &mut Bot, bots: &mut [Bot], clan: u32) -> bool {
    let Some((castle, war_def)) = &realm.scenario.siege else {
        skip(realm.label, "siege", "no castle definition");
        return false;
    };
    let env = realm.scenario.env;
    let request = |npc, op| p::SiegeRequest {
        npc,
        castle: castle.id,
        op,
        town: None,
        rate: None,
        fee: None,
    };
    let Some(guard) = scenario::npc(
        realm.content(),
        Action {
            arg: Some(castle.id.into()),
            ..action("castle_guard")
        },
        env.get("CASTLE_GUARD_NPC"),
        |_| true,
        env.point("CASTLE_GUARD_XYZ"),
        Some(realm.scenario.start[0]),
    ) else {
        skip(
            realm.label,
            "siege",
            format_args!("no NPC template offers castle_guard for castle {}", castle.id),
        );
        return false;
    };
    let (npc, _) = realm.interact(guide, &mut bots[0], &guard, "castle guard",
        |msg| matches!(msg, S::SiegeOpen(open) if open.window == p::SiegeWindow::Guard && open.castle == castle.id)).await;
    let before = realm.state(&bots[0]).await.money;
    let reply = siege_ask(realm, &mut bots[0], request(npc, Siege::Apply)).await;
    assert_eq!(reply.fee, Some(castle.fee));
    assert_eq!(
        realm.state(&bots[0]).await.money,
        before - castle.fee,
        "WAR-100 application fee"
    );
    realm.clear_siege_zones(guide, bots, war_def).await;
    realm.clock.set(1800);
    let closing: Vec<_> = bots
        .iter()
        .chain(std::iter::once(&*guide))
        .map(|bot| bot.peer.trace.len())
        .collect();
    guide.peer.gm(&format!("war open {}", war_def.id)).await;
    let opened = war::wait_war(realm, war_def.id, |row| row.state == cs_storage::WarPhase::Open).await;
    assert_eq!(
        opened.progress.siege_challengers,
        [clan],
        "WAR-101 selected challenger"
    );
    if let Some(index) = castle.objective {
        let objective = rows(realm.content(), "war_objectives")
            .find(|row| number(*row, "war") == Some(war_def.id) && number(*row, "index") == Some(index))
            .expect("castle objective row");
        let zone: ZoneId = number(objective, "zone").unwrap();
        let link: u32 = number(objective, "link").unwrap();
        let template = realm.content().hosted_zones[&zone]
            .data
            .spawns
            .iter()
            .find(|spawn| spawn.objective == Some(link) && spawn.war == Some(war_def.id))
            .unwrap()
            .template;
        let Reply::NpcSpawn {
            id,
            position: [x, _, z],
            ..
        } = realm.command(zone, Cmd::SpawnedNpc(template)).await
        else {
            unreachable!()
        };
        realm.place(guide, &mut bots[0], zone, [x, z]).await;
        realm.unprotect(&bots[0]).await;
        realm.kill(&mut bots[0], id, false).await;
        war::wait_war(realm, war_def.id, |row| row.progress.siege_holder == Some(clan)).await;
        realm.leave_battlefield(guide).await;
        guide.peer.gm(&format!("war close {}", war_def.id)).await;
    } else {
        guide
            .peer
            .gm(&format!("castle owner {} {}", castle.id, CLANS[0]))
            .await;
        guide.peer.gm(&format!("war close {}", war_def.id)).await;
    }
    for bot in bots.iter_mut() {
        bot.peer
            .until("castle owner", |msg| {
                matches!(msg, S::CastleOwner(owner)
            if owner.castle == castle.id && owner.owner.as_ref().is_some_and(|owner| owner.clan == clan))
            })
            .await;
    }
    for (index, step) in war_def.closing.iter().enumerate() {
        realm.clock.set(1800 + i64::from(step.at));
        if step.action == "banish" {
            for bot in bots.iter_mut().filter(|bot| war_def.zones.contains(&bot.zone)) {
                let S::ZoneChange(change) = bot
                    .peer
                    .until("siege exit", |msg| matches!(msg, S::ZoneChange(_)))
                    .await
                else {
                    unreachable!()
                };
                bot.zone = change.zone;
                bot.position = change.position;
                bot.peer.ready(change.zone).await;
            }
        }
        war::wait_war(realm, war_def.id, |row| usize::from(row.next_step) > index).await;
    }
    // WAR-013 `end` stores the closed row and then sends `WarState`. The next scripted GM
    // command (a placement `Teleport`) waits for that message, not for the stored row, so the
    // replay's order follows the script rather than the war task's timing (T-WAR-16).
    for (bot, since) in bots.iter_mut().chain(std::iter::once(&mut *guide)).zip(closing) {
        let closed = |msg: &S| {
            matches!(msg, S::WarState(state)
            if state.war == war_def.id && state.state == p::WarPhase::Closed)
        };
        if !bot.peer.trace[since..].iter().any(closed) {
            bot.peer.until("siege closed", closed).await;
        }
    }
    assert_eq!(castle_state(realm, castle.id).await.owner, Some(clan));
    println!(
        "T-WAR-16 {} siege war {}, castle {}, guard template {} ownership passed",
        realm.label, war_def.id, castle.id, guard.template
    );

    let Some(admin) = scenario::npc(
        realm.content(),
        Action {
            name: "castle_admin",
            arg: Some(castle.id.into()),
            through: env.get("CASTLE_ADMIN_MENU"),
        },
        env.get("CASTLE_ADMIN_NPC"),
        |_| true,
        env.point("CASTLE_ADMIN_XYZ"),
        Some(realm.scenario.start[0]),
    ) else {
        skip(
            realm.label,
            "castle tax",
            format_args!("no NPC template offers castle_admin for castle {}", castle.id),
        );
        return true;
    };
    let Some((town, vendor)) = castle
        .towns
        .iter()
        .enumerate()
        .filter(|(town, _)| {
            env.get::<usize>("CASTLE_TOWN")
                .is_none_or(|wanted| wanted == *town)
        })
        .find_map(|(town, zones)| {
            scenario::npc(
                realm.content(),
                Action {
                    arg: env.get("CASTLE_SHOP"),
                    ..action("shop")
                },
                None,
                |zone| zones.contains(&zone),
                None,
                None,
            )
            .map(|vendor| (u8::try_from(town).unwrap(), vendor))
        })
    else {
        skip(
            realm.label,
            "castle tax",
            format_args!("castle {} has no NPC action shop in its towns", castle.id),
        );
        return true;
    };
    let response = |msg: &S| {
        matches!(msg, S::SiegeOpen(open)
        if open.castle == castle.id && open.window == p::SiegeWindow::Administration)
    };
    let (npc, _) = realm
        .interact(guide, &mut bots[0], &admin, "castle administration", response)
        .await;
    let rate = castle.rate_max;
    let reply = siege_ask(
        realm,
        &mut bots[0],
        p::SiegeRequest {
            town: Some(town),
            rate: Some(rate),
            ..request(npc, Siege::SetRate)
        },
    )
    .await;
    assert_eq!(
        reply.rates.iter().find(|entry| entry.town == town).unwrap().rate,
        rate
    );
    let fund = castle_state(realm, castle.id).await.collected;
    let tax = buy(realm, guide, &mut bots[3], &vendor, "castle", rate, 0).await;
    assert_eq!(castle_state(realm, castle.id).await.collected, fund + tax);
    let (npc, _) = realm
        .interact(guide, &mut bots[0], &admin, "castle administration", response)
        .await;
    let before = realm.state(&bots[0]).await.money;
    let reply = siege_ask(realm, &mut bots[0], request(npc, Siege::Collect)).await;
    assert_eq!(reply.collected, Some(fund + tax));
    assert_eq!(realm.state(&bots[0]).await.money, before + fund + tax);
    assert_eq!(castle_state(realm, castle.id).await.collected, 0);
    println!(
        "T-WAR-16 {} castle {}, town {} tax passed",
        realm.label, castle.id, town
    );
    true
}

pub(super) async fn arenas(realm: &Realm, guide: &mut Bot, bot: &mut Bot) -> bool {
    let env = realm.scenario.env;
    let lobby = env.get("ARENA_LOBBY_ZONE");
    let Some(clerk) = scenario::npc(
        realm.content(),
        action("arenas"),
        env.get("ARENA_CLERK"),
        |zone| lobby.is_none_or(|lobby| zone == lobby),
        env.point("ARENA_CLERK_XYZ"),
        Some(lobby.unwrap_or(realm.scenario.start[0])),
    ) else {
        skip(realm.label, "arena list", "no NPC template offers arenas");
        return false;
    };
    let (npc, S::ArenaList(list)) = realm
        .interact(guide, bot, &clerk, "arena list", |msg| {
            matches!(msg, S::ArenaList(_))
        })
        .await
    else {
        unreachable!()
    };
    assert_eq!((list.npc, list.page), (npc, 0));
    println!(
        "T-WAR-16 {} arena list NPC template {} in zone {} passed",
        realm.label, clerk.template, clerk.zone
    );
    true
}

async fn duel_state(bot: &mut Bot, state: p::DuelPhase, result: Option<p::DuelResult>) {
    let S::DuelState(reply) = bot
        .peer
        .until("duel state", |msg| matches!(msg, S::DuelState(_)))
        .await
    else {
        unreachable!()
    };
    assert_eq!((reply.state, reply.code, reply.result), (state, Code::Ok, result));
}

/// The centre of an area of `zone` whose `hostility_areas` row lets every player strike every other.
fn fighting_area(content: &ContentBundle, zone: ZoneId) -> Option<[f32; 2]> {
    use cs_formats::table::Value as Cell;
    use cs_formats::zone::{AreaShape, Zone};
    let row = rows(content, "zones").find(|row| number::<ZoneId>(*row, "id") == Some(zone))?;
    let Some(Cell::Asset(asset)) = row.get("zone") else {
        return None;
    };
    let map = Zone::from_slice(&content.resolver.read(&asset.parse().ok()?).ok()?).ok()?;
    let fighting: Vec<u16> = rows(content, "hostility_areas")
        .filter(|row| scenario::text(*row, "players") == Some("all"))
        .filter_map(|row| number(row, "code"))
        .collect();
    map.areas
        .iter()
        .find(|area| fighting.contains(&area.code))
        .map(|area| match area.shape {
            AreaShape::Circle { center, .. } => center,
            AreaShape::Rectangle(rect) => [
                rect.min[0].midpoint(rect.max[0]),
                rect.min[1].midpoint(rect.max[1]),
            ],
        })
}

/// WAR-081 (Q-2490), `duel.mode = move`: both get `DuelState { none, ok }` at once and stand on
/// their `duel.areas` points; they walk (the helper places them) to an area where the zone lets them
/// strike each other, and one kills the other there. A death like any other: no result, and nobody
/// is moved back, refilled or told anything once `duel.max_seconds` would have passed.
async fn duel_move(realm: &Realm, guide: &mut Bot, [a, b]: [&mut Bot; 2], arena: ZoneId) {
    let areas: Vec<[f32; 4]> = realm
        .content()
        .profile
        .list("duel.areas")
        .unwrap_or_default()
        .iter()
        .filter_map(|area| {
            let cs_profile::ProfileValue::List(values) = area else {
                return None;
            };
            let numbers: Vec<f32> = values
                .iter()
                .filter_map(|value| match value {
                    cs_profile::ProfileValue::Int(value) => Some(*value as f32),
                    cs_profile::ProfileValue::Float(value) => Some(*value as f32),
                    _ => None,
                })
                .collect();
            numbers.try_into().ok()
        })
        .collect();
    assert_eq!(areas.len(), 2, "duel.areas");
    for (bot, [x, z, end_x, end_z]) in [(&mut *a, areas[0]), (&mut *b, areas[1])] {
        let start = bot.peer.trace.len();
        bot.transfer(arena).await;
        if !bot.peer.trace[start..]
            .iter()
            .any(|msg| matches!(msg, S::DuelState(_)))
        {
            duel_state(bot, p::DuelPhase::None, None).await;
        } else {
            assert!(
                bot.peer.trace[start..]
                    .iter()
                    .any(|msg| matches!(msg, S::DuelState(row)
                if row.state == p::DuelPhase::None && row.code == Code::Ok && row.result.is_none()))
            );
        }
        let [px, _, pz] = bot.position;
        assert!(
            (x..=end_x).contains(&px) && (z..=end_z).contains(&pz),
            "duel area point {:?}",
            bot.position
        );
        realm.unprotect(bot).await;
    }
    let env = realm.scenario.env;
    let Some(ring) = env
        .point("DUEL_STRIKE_XZ")
        .or_else(|| fighting_area(realm.content(), arena))
    else {
        skip(
            realm.label,
            "duel strike",
            "no area of the duel zone lets every player strike",
        );
        return;
    };
    realm.place(guide, a, arena, ring).await;
    realm.place(guide, b, arena, ring).await;
    realm.unprotect(a).await;
    realm.unprotect(b).await;
    realm.kill(a, b.entity, true).await;
    let since = [a.peer.trace.len(), b.peer.trace.len()];
    let limit = i64::from(int::<u32>(realm.content(), "duel.max_seconds"));
    realm.clock.set(realm.clock.now() + limit + 1);
    assert!(realm.server.war_tick_for_test().await);
    realm.command(arena, Cmd::AdvanceTicks(10)).await;
    for (bot, since) in [(&mut *a, since[0]), (&mut *b, since[1])] {
        bot.peer.finish_stream().await;
        assert!(
            !bot.peer.trace[since..]
                .iter()
                .any(|msg| matches!(msg, S::DuelState(_) | S::ZoneChange(_))),
            "a duel that only moves ended or moved back"
        );
        assert_eq!(bot.zone, arena);
    }
    let Reply::PlayerVitals { hp, .. } = realm.command(arena, Cmd::PlayerVitals(b.entity)).await else {
        unreachable!()
    };
    assert_eq!(hp, 0, "the dead duelist was refilled");
}

pub(super) async fn duel(realm: &Realm, guide: &mut Bot, bots: &mut [Bot]) -> bool {
    let Some(arena) = realm.scenario.duel else {
        skip(realm.label, "duel", "no duel.arenas");
        return false;
    };
    let env = realm.scenario.env;
    env.check(
        "DUEL_ANSWER_S",
        realm.content().profile.float("duel.answer_time").unwrap(),
    );
    env.check("DUEL_MAX_S", int::<u32>(realm.content(), "duel.max_seconds"));
    let legal = scenario::ids::<ZoneId>(realm.content(), "duel.zones");
    let zone = env
        .get("DUEL_FROM_ZONE")
        .or_else(|| {
            legal
                .iter()
                .copied()
                .find(|zone| realm.content().hosted_zones.contains_key(zone))
        })
        .unwrap_or(realm.scenario.start[0]);
    assert!(
        legal.is_empty() || legal.contains(&zone),
        "duel origin zone {zone} is not permitted"
    );
    let [x, _, z] = realm.content().hosted_zones[&zone].data.start.position;
    realm.open_service_zone(guide, zone).await;
    let origins = env
        .points("DUEL_FROM_XZ")
        .unwrap_or_else(|| vec![[x, z], [x + 0.25, z]]);
    let [a, b] = &mut bots[2..4] else { unreachable!() };
    realm.place(guide, a, zone, origins[0]).await;
    realm.place(guide, b, zone, origins[1]).await;
    let positions = [a.position, b.position];
    let current = |bot: &Bot| (bot.peer.player.id, bot.entity);
    let (a_id, _) = current(a);
    let (b_id, _) = current(b);
    let standing_before = [realm.state(a).await.standing, realm.state(b).await.standing];
    a.peer
        .bot
        .send(C::DuelChallenge(p::DuelChallenge {
            target: b.peer.player.name.clone(),
        }))
        .unwrap();
    duel_state(a, p::DuelPhase::Waiting, None).await;
    duel_state(b, p::DuelPhase::Challenged, None).await;
    b.peer
        .bot
        .send(C::DuelAnswer(p::DuelAnswer { accept: true }))
        .unwrap();
    if realm.content().profile.str("duel.mode") == Some("move") {
        duel_move(realm, guide, [a, b], arena).await;
        println!(
            "T-WAR-16 {} duel that only moves, zone {arena} passed",
            realm.label
        );
        return true;
    }
    // The sender's transfer and the Fighting reply can arrive in either order.
    for bot in [&mut *a, &mut *b] {
        let start = bot.peer.trace.len();
        bot.transfer(arena).await;
        if !bot.peer.trace[start..]
            .iter()
            .any(|msg| matches!(msg, S::DuelState(_)))
        {
            duel_state(bot, p::DuelPhase::Fighting, None).await;
        } else {
            assert!(
                bot.peer.trace[start..]
                    .iter()
                    .any(|msg| matches!(msg, S::DuelState(row)
                if row.state == p::DuelPhase::Fighting && row.code == Code::Ok))
            );
        }
        realm.unprotect(bot).await;
    }
    // The duel's two areas may be far apart. Bring the fighters within strike range using the helper.
    realm.place(guide, b, arena, [a.position[0], a.position[2]]).await;
    realm.unprotect(b).await;
    realm.kill(a, b.entity, true).await;
    for (bot, result, origin) in [
        (&mut *a, p::DuelResult::Won, positions[0]),
        (&mut *b, p::DuelResult::Lost, positions[1]),
    ] {
        let start = bot.peer.trace.len();
        bot.transfer(zone).await;
        if !bot.peer.trace[start..]
            .iter()
            .any(|msg| matches!(msg, S::DuelState(_)))
        {
            duel_state(bot, p::DuelPhase::None, Some(result)).await;
        } else {
            assert!(
                bot.peer.trace[start..]
                    .iter()
                    .any(|msg| matches!(msg, S::DuelState(row)
                if row.state == p::DuelPhase::None && row.code == Code::Ok && row.result == Some(result)))
            );
        }
        assert!(bot.position == origin, "duel return position");
        let state = realm.state(bot).await;
        let Reply::RuleEntity(view) = realm.command(zone, Cmd::RuleEntity(bot.entity)).await else {
            unreachable!()
        };
        assert_eq!(
            i64::from(state.hp),
            view.field("hp_max").unwrap().as_int().unwrap(),
            "duel return with full HP"
        );
    }
    assert_eq!([a.peer.player.id, b.peer.player.id], [a_id, b_id]);
    assert_eq!(
        [realm.state(a).await.standing, realm.state(b).await.standing],
        standing_before
    );
    println!("T-WAR-16 {} duel zone {arena} passed", realm.label);
    true
}
