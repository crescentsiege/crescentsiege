mod plan;

use std::collections::BTreeMap;

use cs_profile::items::condition::Context;
use cs_proto::{
    EntityId, ItemCode, ItemDetail, Role, ServerMessage, ServiceAction, ServiceEffect, ServiceInput,
    ServiceOpen, ServiceRequest, ServiceResult,
};
use cs_script::Value;
use cs_storage::{CharId, ItemInstance, ItemPlace, ServiceSecret, StatValue, password};
use tokio::sync::oneshot;
use tokio::time::Instant;
use zeroize::Zeroizing;

use crate::inventory::services::{Recipe, Service, Target, TextInput};
use crate::inventory::{InventoryProfile, ItemError, ItemOutcome, ItemPlayer, Places, from_slots};

use super::{Resident, TransferReply, Zone};

use super::windows::Window;

// Keep the text out of diagnostics and clear the plaintext when the request no longer needs it.
pub(in crate::zone) struct Request {
    seq: u16,
    npc: EntityId,
    service: u16,
    action: ServiceAction,
    inputs: Vec<ServiceInput>,
    text: Zeroizing<String>,
    has_text: bool,
}

impl From<ServiceRequest> for Request {
    fn from(input: ServiceRequest) -> Self {
        let text = Zeroizing::new(input.text.unwrap_or_default());
        Self {
            seq: input.seq,
            npc: input.npc,
            service: input.service,
            action: input.action,
            inputs: input.inputs,
            has_text: !text.is_empty(),
            text,
        }
    }
}

impl Request {
    fn response(&self) -> ServiceResult {
        ServiceResult {
            seq: self.seq,
            service: self.service,
            action: self.action,
            code: ItemCode::Ok,
            outcome: 0,
            result: None,
            detail: None,
        }
    }
}

pub(super) struct Refusal(pub(super) ItemCode, pub(super) Option<&'static str>);

impl From<ItemCode> for Refusal {
    fn from(code: ItemCode) -> Self {
        Self(code, None)
    }
}

impl From<ItemError> for Refusal {
    fn from(error: ItemError) -> Self {
        ItemCode::from(error).into()
    }
}

const WRONG_SECRET: Refusal = Refusal(ItemCode::Requirements, Some("items.service.secret_wrong"));
const TEXT_MISSING: Refusal = Refusal(ItemCode::Requirements, Some("items.service.text_missing"));

type SecretResult = Result<Option<ServiceSecret>, Refusal>;
pub(super) type SecretReply = oneshot::Receiver<SecretResult>;

pub(in crate::zone) struct SecretCheck {
    entity: EntityId,
    request: Request,
    opened: Instant,
    done: oneshot::Sender<()>,
    check: SecretReply,
}

pub(super) struct ServiceCommit {
    pub(super) entity: EntityId,
    reply: ServiceResult,
    npc: Option<EntityId>,
    pub(super) done: oneshot::Sender<()>,
    pub(super) enrolment: Option<ServiceSecret>,
    pub(super) payment: Option<CurrencyPayment>,
    pub(super) familiar: Option<cs_storage::FamiliarWrite>,
}

pub(super) struct CurrencyPayment {
    pub(super) stored: Vec<StatValue>,
    stat: u16,
    cost: i32,
}

impl CurrencyPayment {
    pub(super) fn apply(self, stats: &mut [StatValue]) {
        if let Some(stat) = stats.iter_mut().find(|stat| stat.id == self.stat) {
            stat.value = stat.value.saturating_sub(self.cost);
        }
    }
}

struct Staged<'a, T> {
    input: &'a ServiceInput,
    place: ItemPlace,
    item: &'a ItemInstance,
    context: T,
}

struct Selected<'a> {
    recipe: &'a Recipe,
}

impl Zone {
    /// Opens a service window at `npc`. `check_range` is false only for the test hook that opens
    /// a service the way an operator would, without standing by the NPC.
    pub(in crate::zone) fn open_service(
        &mut self,
        character: CharId,
        npc: EntityId,
        service: u16,
        check_range: bool,
    ) -> ItemOutcome<()> {
        let entity = self.entity(character).map_err(|_| ItemError::Stale)?;
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemError::Stale)?;
        if !player.alive() {
            return Err(ItemError::Refused(ItemCode::Dead));
        }
        if player.inventory.trading() {
            return Err(ItemError::Refused(ItemCode::Trading));
        }
        if player.inventory.transfer_pending {
            return Err(ItemError::Busy);
        }
        self.service_npc(player, npc, check_range)?;
        if !self.simulation.inventory.services.entries.contains_key(&service) {
            return Err(ItemError::Refused(ItemCode::Unavailable));
        }
        self.set_npc_window(
            entity,
            npc,
            Window::Service {
                id: service,
                opened: Instant::now(),
                object: None,
                npc: Some(npc),
            },
            0,
            ServerMessage::ServiceOpen(ServiceOpen { npc, service }),
        );
        // Q-2248 (REF-030): the window opened without a range check keeps that mark, so the
        // periodic range check and its requests skip the NPC's distance.
        #[cfg(feature = "test-hooks")]
        if !check_range
            && let Some(session) = self
                .residents
                .get_mut(&entity)
                .and_then(|player| player.inventory.window.as_mut())
        {
            session.anywhere = true;
        }
        Ok(())
    }

    pub(in crate::zone) fn open_object_service(
        &mut self,
        entity: EntityId,
        npc: Option<EntityId>,
        object: u32,
        service: u16,
    ) -> ItemOutcome<()> {
        let player = self.residents.get(&entity).ok_or(ItemError::Stale)?;
        if player.inventory.transfer_pending {
            return Err(ItemError::Busy);
        }
        if !self.simulation.inventory.services.entries.contains_key(&service) {
            return Err(ItemError::WrongState);
        }
        let source = npc.unwrap_or(object);
        self.set_npc_window(
            entity,
            source,
            Window::Service {
                id: service,
                opened: Instant::now(),
                object: Some(object),
                npc,
            },
            0,
            ServerMessage::ServiceOpen(ServiceOpen { npc: source, service }),
        );
        Ok(())
    }

    /// The live NPC `npc`, refused `too_far` out of the window range when `check_range`.
    fn service_npc(
        &self,
        player: &Resident,
        npc: EntityId,
        check_range: bool,
    ) -> ItemOutcome<&crate::zone::npc::Npc> {
        let npc = self
            .npcs
            .entities
            .get(&npc)
            .filter(|npc| npc.alive())
            .ok_or(ItemError::WrongState)?;
        if check_range && !self.npc_in_range(player, npc.id) {
            return Err(ItemError::Refused(ItemCode::TooFar));
        }
        Ok(npc)
    }

    pub(in crate::zone) fn service_request(
        &mut self,
        character: CharId,
        input: Request,
        done: oneshot::Sender<()>,
    ) {
        let Some(player) = self.resident_in_zone(character) else {
            tracing::debug!(%character, "ignored service request after leaving the zone");
            let _ = done.send(());
            return;
        };
        self.run_service(player.spawn.id, input, done, None);
    }

    fn run_service(
        &mut self,
        entity: EntityId,
        mut request: Request,
        done: oneshot::Sender<()>,
        checked: Option<(Instant, SecretResult)>,
    ) {
        if done.is_closed() {
            return;
        }
        let mut reply = request.response();
        let mut session_npc = None;
        let profile = &self.simulation.inventory;
        let result = (|| {
            let player = self
                .residents
                .get(&entity)
                .filter(|player| !player.frozen)
                .ok_or(ItemCode::Stale)?;
            let before = from_slots(&player.character.state.inventory);
            let (opened, object, npc) = check_common(profile, player, &before, &request)?;
            if checked.as_ref().is_some_and(|(expected, _)| *expected != opened) {
                return Err(ItemCode::WrongState.into());
            }
            if let Some(object) = object
                && !self.object_in_range(player, object)
            {
                return Err(ItemCode::TooFar.into());
            }
            // Q-2248: a window opened with no NPC to stand by is served at any distance.
            let check_range = !player
                .inventory
                .window
                .as_ref()
                .is_some_and(|session| session.anywhere());
            let npc = npc
                .map(|id| self.service_npc(player, id, check_range))
                .transpose()?;
            session_npc = npc.map(|npc| npc.id);
            let service = profile
                .services
                .entries
                .get(&request.service)
                .ok_or(ItemCode::WrongState)?;
            let preview = request.action == ServiceAction::Preview;
            if preview && !service.preview {
                return Err(ItemCode::Unavailable.into());
            }
            let context = player.item_player(&self.rules);
            let staged = stage(profile, &context, service, &request.inputs, &before)?;
            let selected = select_recipe(profile, request.service, service, &staged)?;
            if (selected.recipe.needs_text || service.text == TextInput::Required) && !request.has_text {
                return Err(TEXT_MISSING);
            }
            let enrolment = if let Some((_, result)) = checked {
                result?
            } else if service.text == TextInput::Secret {
                // A profile rule can reject or supply its own policy. Suppress script diagnostics
                // for this call because a script may include the input in an error or print.
                let allowed =
                    tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), || {
                        self.rules.call_override(
                            "service_text_check",
                            &[
                                context.rule_view.clone(),
                                service.view.clone(),
                                Value::Str(request.text.to_string()),
                            ],
                        )
                    });
                match allowed {
                    Some(Value::Bool(true)) => None,
                    Some(_) => return Err(WRONG_SECRET),
                    None => {
                        if !request.has_text {
                            return Err(WRONG_SECRET);
                        }
                        let account = player.character.account_id.ok_or(ItemCode::Other)?;
                        let key = service.key.clone();
                        let text = std::mem::take(&mut request.text);
                        return Ok(Next::Verify(
                            opened,
                            self.verify_service_secret(account, key, text, preview)?,
                        ));
                    }
                }
            } else {
                None
            };
            let input = plan::Input {
                before: &before,
                staged: &staged,
                profile,
                context: &context,
                service,
                request: &request,
                selected,
                npc,
                capacity: player.inventory.summary.weight.capacity,
            };
            match self.plan_service(input, &mut reply)? {
                Some(commit) => Ok(Next::Commit(Box::new(commit), enrolment)),
                None => Ok(Next::Reply),
            }
        })();
        match result {
            Ok(Next::Verify(opened, check)) => {
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.inventory.transfer_pending = true;
                }
                self.service_checks.push(SecretCheck {
                    entity,
                    request,
                    opened,
                    done,
                    check,
                });
            }
            Ok(Next::Commit(commit, enrolment)) => {
                let (transfer, payment, familiar) = *commit;
                self.begin_item_transfer_with(
                    transfer,
                    TransferReply::Service(Box::new(ServiceCommit {
                        entity,
                        reply,
                        npc: session_npc,
                        done,
                        enrolment,
                        payment,
                        familiar,
                    })),
                );
            }
            Ok(Next::Reply) => self.send_performed_result(entity, session_npc, reply, done),
            Err(error) => {
                if error.0 == ItemCode::TooFar
                    && let Some(player) = self.residents.get_mut(&entity)
                {
                    player.close_npc_window(Some(ItemCode::TooFar));
                }
                refuse(&mut reply, error);
                self.send_service_result(entity, reply, done);
            }
        }
    }

    pub(super) fn verify_service_secret(
        &self,
        account: cs_storage::AccountId,
        key: String,
        text: Zeroizing<String>,
        preview: bool,
    ) -> Result<SecretReply, Refusal> {
        let slot = self
            .simulation
            .service_hash_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ItemCode::Busy)?;
        let stored = self
            .simulation
            .storage
            .load_service_secret(account, key.clone())
            .map_err(|_| ItemCode::Other)?;
        let config = self.simulation.service_hash;
        let (send, receive) = oneshot::channel();
        tokio::spawn(async move {
            let result = async {
                let stored = stored.await.map_err(|_| ItemCode::Other)?;
                tokio::task::spawn_blocking(move || {
                    // A panic fails this check only (`Other`), handled (ENG-049).
                    let _handled = cs_platform::crash::PanicsHandled::enter();
                    let _slot = slot;
                    if let Some(stored) = stored {
                        return match password::verify(&text, &stored) {
                            Ok(true) => Ok(None),
                            Ok(false) => Err(WRONG_SECRET),
                            Err(_) => Err(ItemCode::Other.into()),
                        };
                    }
                    if preview {
                        return Ok(None);
                    }
                    let hash = password::hash(&text, &config).map_err(|_| ItemCode::Other)?;
                    Ok(Some(ServiceSecret { account, key, hash }))
                })
                .await
                .map_err(|_| ItemCode::Other)?
            }
            .await;
            let _ = send.send(result);
        });
        Ok(receive)
    }

    pub(in crate::zone) fn complete_service_checks(&mut self) {
        for mut pending in std::mem::take(&mut self.service_checks) {
            let result = match pending.check.try_recv() {
                Ok(result) => result,
                Err(oneshot::error::TryRecvError::Empty) if !pending.done.is_closed() => {
                    self.service_checks.push(pending);
                    continue;
                }
                Err(_) => Err(ItemCode::Other.into()),
            };
            if let Some(player) = self.residents.get_mut(&pending.entity) {
                player.inventory.transfer_pending = false;
                for freeze in player.inventory.after_transfer_freeze.drain(..) {
                    let _ = freeze.send(());
                }
            }
            self.run_service(
                pending.entity,
                pending.request,
                pending.done,
                Some((pending.opened, result)),
            );
        }
    }

    pub(super) fn finish_service_commit(&self, mut request: ServiceCommit, outcome: ItemOutcome<()>) {
        if let Err(error) = outcome {
            let refusal = match error {
                ItemError::FamiliarNameTaken => Refusal(ItemCode::Requirements, Some("familiars.name_taken")),
                error => error.into(),
            };
            refuse(&mut request.reply, refusal);
        }
        self.send_performed_result(request.entity, request.npc, request.reply, request.done);
    }

    /// ISV-083 (Q-1615): the `ServiceResult`, then, after a perform whose outcome has an
    /// `npc_effect`, a `ServiceEffect` to every player whose interest area holds the session's NPC.
    fn send_performed_result(
        &self,
        entity: EntityId,
        npc: Option<EntityId>,
        reply: ServiceResult,
        done: oneshot::Sender<()>,
    ) {
        let effect = npc
            .filter(|_| reply.code == ItemCode::Ok && reply.action == ServiceAction::Perform)
            .and_then(|npc| {
                let services = &self.simulation.inventory.services;
                Some((npc, services.npc_effect(reply.service, reply.outcome)?))
            });
        self.send_service_result(entity, reply, done);
        if let Some((npc, effect)) = effect {
            let message = ServerMessage::ServiceEffect(ServiceEffect { npc, effect });
            self.send_entity_update(npc, &self.neighbours(npc), &message);
        }
    }

    fn send_service_result(&self, entity: EntityId, reply: ServiceResult, done: oneshot::Sender<()>) {
        if let Some(player) = self.residents.get(&entity).filter(|player| !player.frozen) {
            if reply.code == ItemCode::Other {
                tracing::warn!(%entity, service = reply.service, seq = reply.seq, "item service failed");
            }
            player
                .output
                .send(Role::World, ServerMessage::ServiceResult(reply));
        }
        let _ = done.send(());
    }
}

enum Next {
    Verify(Instant, SecretReply),
    Commit(Box<plan::Commit>, Option<ServiceSecret>),
    Reply,
}

fn refuse(reply: &mut ServiceResult, refusal: Refusal) {
    reply.code = refusal.0;
    reply.outcome = 0;
    reply.result = None;
    reply.detail = refusal.1.map(|text| ItemDetail {
        text: text.to_owned(),
        args: Vec::new(),
    });
}

fn at(input: &ServiceInput) -> ItemPlace {
    ItemPlace {
        area: input.pos.area,
        index: input.pos.index,
    }
}

fn check_common(
    profile: &InventoryProfile,
    player: &Resident,
    before: &Places,
    request: &Request,
) -> Result<(Instant, Option<u32>, Option<EntityId>), ItemCode> {
    if request.inputs.iter().any(|input| {
        let place = at(input);
        !profile.exists(place, before, false)
            || before.get(&place).is_none_or(|item| item.serial != input.serial)
    }) {
        return Err(ItemCode::Stale);
    }
    if !player.alive() {
        return Err(ItemCode::Dead);
    }
    if player.inventory.trading() {
        return Err(ItemCode::Trading);
    }
    if player.inventory.transfer_pending
        || request
            .inputs
            .iter()
            .any(|input| player.inventory.place_locked(at(input)))
    {
        return Err(ItemCode::Busy);
    }
    let session = player
        .inventory
        .window
        .as_ref()
        .filter(|session| session.npc == request.npc);
    match session.map(|session| session.window) {
        Some(Window::Service {
            id,
            opened,
            object,
            npc,
        }) if id == request.service => Ok((opened, object, npc)),
        _ => Err(ItemCode::WrongState),
    }
}

fn stage<'a>(
    profile: &'a InventoryProfile,
    player: &'a ItemPlayer<'_>,
    service: &Service,
    inputs: &'a [ServiceInput],
    before: &'a Places,
) -> Result<Vec<Staged<'a, impl Context>>, ItemCode> {
    let mut sources = BTreeMap::<_, (u64, bool)>::new();
    let mut roles = BTreeMap::<_, (usize, usize)>::new();
    // ISV-080 (Q-2608): roles with the same `same_divisor` and `same_modulus` are tested together.
    let mut same_groups = BTreeMap::<(u32, u32), (u32, u32)>::new();
    let mut staged = Vec::new();
    for input in inputs {
        let place = at(input);
        let item = before.get(&place).ok_or(ItemCode::Stale)?;
        let role = service.roles.get(&input.role).ok_or(ItemCode::NotAllowed)?;
        let count = if role.one_per_place { 1 } else { role.count };
        let unseal = input.role == 0 && service.unseal_state == Some(item.state);
        if !profile.is_bag(place.area)
            || input.count != count
            || (profile.state_has_flag(item, "no_service") && !unseal)
        {
            return Err(ItemCode::NotAllowed);
        }
        let source = sources.entry(place).or_default();
        if source.0 > 0 && (source.1 || role.one_per_place) {
            return Err(ItemCode::NotAllowed);
        }
        source.0 += u64::from(count);
        source.1 = role.one_per_place;
        let context = profile
            .service_conditions(item, player)
            .ok_or(ItemCode::NotAllowed)?;
        if source.0 > u64::from(item.count) || !role.accept.evaluate(&context) {
            return Err(ItemCode::NotAllowed);
        }
        let tally = roles.entry(input.role).or_default();
        tally.0 += 1;
        if tally.0 > usize::from(role.slots) {
            return Err(ItemCode::NotAllowed);
        }
        if let Some((condition, max)) = &role.limit
            && condition.evaluate(&context)
        {
            tally.1 += 1;
            if tally.1 > usize::from(*max) {
                return Err(ItemCode::NotAllowed);
            }
        }
        if let Some((divisor, modulus)) = role.same {
            let same = (item.item / divisor, item.item % modulus);
            if same_groups
                .insert((divisor, modulus), same)
                .is_some_and(|earlier| earlier != same)
            {
                return Err(ItemCode::NotAllowed);
            }
        }
        staged.push(Staged {
            input,
            place,
            item,
            context,
        });
    }
    if service
        .roles
        .iter()
        .any(|(id, role)| roles.get(id).map_or(0, |tally| tally.0) < usize::from(role.required))
    {
        return Err(ItemCode::NotAllowed);
    }
    Ok(staged)
}

fn select_recipe<'a>(
    profile: &'a InventoryProfile,
    id: u16,
    service: &Service,
    staged: &[Staged<'_, impl Context>],
) -> Result<Selected<'a>, ItemCode> {
    let mut materials = BTreeMap::new();
    // ISV-082 (Q-2608): only the inputs of roles whose `material` holds are the recipe's materials;
    // the other roles' inputs are judged by `match` alone.
    for entry in staged.iter().filter(|entry| {
        service
            .roles
            .get(&entry.input.role)
            .is_some_and(|role| role.material)
    }) {
        *materials.entry(entry.item.item).or_default() += u64::from(entry.input.count);
    }
    let recipe = profile
        .services
        .recipes
        .get(&id)
        .into_iter()
        .flat_map(|recipes| recipes.values())
        .find(|recipe| {
            recipe.materials == materials
                && staged.iter().all(|entry| {
                    recipe
                        .conditions
                        .get(&entry.input.role)
                        .is_none_or(|cond| cond.evaluate(&entry.context))
                })
        })
        .ok_or(ItemCode::Requirements)?;
    let unsealing = staged
        .iter()
        .any(|entry| entry.input.role == 0 && service.unseal_state == Some(entry.item.state));
    if unsealing {
        let success = &recipe.success;
        let failure = &recipe.failure;
        let mut targets = staged.iter().filter(|entry| entry.input.role == 0);
        let target = targets.next().ok_or(ItemCode::NotAllowed)?;
        if targets.next().is_some()
            || target.input.count != target.item.count
            || success.target != Target::Keep
            || success.set_state != Some(0)
            || failure.target != Target::Keep
            || success.consume.contains(&0)
            || failure.consume.contains(&0)
            || staged
                .iter()
                .any(|entry| entry.place == target.place && entry.input.role != 0)
        {
            return Err(ItemCode::NotAllowed);
        }
    }
    Ok(Selected { recipe })
}
