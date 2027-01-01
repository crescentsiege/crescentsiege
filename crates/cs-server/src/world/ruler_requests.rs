//! Route ruler requests through the zone that owns their character holdings.

use cs_proto::{RulerCommandKind, ServerMessage, TreasuryOp, WkcCode};

use crate::{
    war::CommandCaller,
    zone::{ZoneHandle, ZoneSession, inventory::rulers::Request},
};

use super::WorldContext;

pub(super) async fn dispatch(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    zone: &ZoneHandle,
    mut request: Request,
) -> bool {
    let world = ctx.world.config.id;
    let simulation = &ctx.data.simulation;
    let command = if let Request::Command(command, _) = &request {
        Some(command)
    } else {
        None
    };
    let (zone, character) =
        if let Some(command) = command.filter(|command| command.command == RulerCommandKind::Prize) {
            if simulation.wars.ruler(world, caller.nation) != Some(caller.char_id) {
                return ctx.send(request.refusal(WkcCode::NotRuler));
            }
            let Some(target) = command
                .name
                .as_deref()
                .and_then(|name| simulation.session_by_name(world, name))
                .filter(|target| target.nation == caller.nation)
            else {
                return ctx.send(request.refusal(WkcCode::NotFound));
            };
            let Some(zone) = target
                .resident_key()
                .and_then(|zone| simulation.zone_at(world, zone))
            else {
                return ctx.send(request.refusal(WkcCode::NotFound));
            };
            request = Request::Command(
                command.clone(),
                Some(CommandCaller {
                    world,
                    nation: caller.nation,
                    id: caller.char_id,
                }),
            );
            (zone, target.char_id)
        } else {
            (zone.clone(), caller.char_id)
        };
    let fallback = request.refusal(WkcCode::NotAllowed);
    let response = zone.ruler_request(character, request).await.unwrap_or(fallback);
    let changed = matches!(&response, ServerMessage::TreasuryReply(reply) if reply.op == TreasuryOp::SetRate && reply.code == WkcCode::Ok);
    let sent = ctx.send(response);
    if changed {
        for id in simulation.wars.taxed_zones(caller.nation) {
            if let Some(zone) = simulation.zone(world, id) {
                zone.refresh_rules(None).await;
            }
        }
    }
    sent
}
