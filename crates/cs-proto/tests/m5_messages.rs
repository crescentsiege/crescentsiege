use cs_proto::*;
use proptest::prelude::*;

#[derive(Clone, Copy)]
enum Sample {
    Min,
    MinPresent,
    Random(u64),
    Max,
}

impl Sample {
    fn number(self, min: u64, max: u64) -> u64 {
        match self {
            Self::Min | Self::MinPresent => min,
            Self::Random(value) => match (max - min).checked_add(1) {
                Some(width) => min + value % width,
                None => value,
            },
            Self::Max => max,
        }
    }

    fn u8(self) -> u8 {
        self.number(0, u8::MAX.into()) as u8
    }

    fn u16(self) -> u16 {
        self.number(0, u16::MAX.into()) as u16
    }

    fn u32(self) -> u32 {
        self.number(0, u32::MAX.into()) as u32
    }

    fn u64(self) -> u64 {
        self.number(0, u64::MAX)
    }

    fn finite(self, random: f32) -> f32 {
        match self {
            Self::Min | Self::MinPresent => f32::MIN,
            Self::Random(_) => random,
            Self::Max => f32::MAX,
        }
    }

    #[allow(clippy::indexing_slicing, reason = "every test case passes a nonempty slice")]
    fn choose<T: Copy>(self, values: &[T]) -> T {
        values[self.number(0, (values.len() - 1) as u64) as usize]
    }

    fn present(self) -> bool {
        matches!(self, Self::MinPresent) || self.choose(&[false, true])
    }

    fn list<T>(self, bound: usize, item: impl Fn(usize) -> T) -> Vec<T> {
        (0..self.number(0, bound as u64) as usize).map(item).collect()
    }

    fn text(self, bound: usize, character: char) -> String {
        let bytes = self.number(0, bound as u64) as usize;
        let width = character.len_utf8();
        let mut text = character.to_string().repeat(bytes / width);
        text.push_str(&"x".repeat(bytes % width));
        text
    }

    fn equipment(self) -> Vec<EquipmentEntry> {
        self.list(32, |index| EquipmentEntry {
            slot: self.u8().wrapping_add(index as u8),
            item: self.u32(),
        })
    }

    fn wear(self) -> Option<Vec<WearEntry>> {
        self.present().then(|| {
            self.list(32, |index| WearEntry {
                slot: self.u8().wrapping_add(index as u8),
                percent: self.number(0, 100) as u8,
            })
        })
    }

    fn social(self, character: char) -> SocialTag {
        SocialTag {
            clan: self.present().then(|| SocialClan {
                id: self.number(1, u32::MAX.into()) as u32,
                name: self.text(48, character),
                duty: self.u8(),
                tier: self.u8(),
                grade: self.u8(),
                alliance: self.u32(),
                symbol: self.u16(),
                cloak: self.u16(),
                cloak_colour: self.u32() & 0x00ff_ffff,
                place: self.u8(),
            }),
            mark: self.u16(),
            room: self.present().then(|| SocialRoom {
                room: self.u32(),
                title: self.text(64, character),
                locked: self.present(),
            }),
        }
    }

    fn stats(self) -> Vec<StatValue> {
        self.list(64, |index| StatValue {
            id: self.u16().wrapping_add(index as u16),
            value: (self.u32() ^ 0x8000_0000) as i32,
        })
    }
}

fn summary(sample: Sample, character: char) -> CharSummary {
    CharSummary {
        id: sample.u64(),
        name: sample.text(32, character),
        nation: sample.u8(),
        race: sample.u16(),
        class: sample.u16(),
        level: sample.u16(),
        zone: sample.u16(),
        appearance: sample.list(16, |_| sample.u16()),
        equipment: sample.equipment(),
    }
}

fn char_state(sample: Sample, character: char) -> CharState {
    let summary = summary(sample, character);
    CharState {
        id: summary.id,
        name: summary.name,
        nation: summary.nation,
        race: summary.race,
        class: summary.class,
        level: summary.level,
        zone: summary.zone,
        appearance: summary.appearance,
        equipment: summary.equipment,
        hp: sample.u32(),
        hp_max: sample.u32(),
        mp: sample.u32(),
        mp_max: sample.u32(),
        stats: sample.stats(),
        experience: sample.u64(),
        experience_next: sample.u64(),
        flags: sample.u32(),
        social: sample.present().then(|| sample.social(character)),
    }
}

fn entity_spawn(sample: Sample, character: char, kind: EntityKind, number: f32) -> EntitySpawn {
    let is_player = kind == EntityKind::Player;
    EntitySpawn {
        id: sample.u32(),
        kind,
        template: sample.u32(),
        name: sample.text(32, character),
        position: [sample.finite(number); 3],
        heading: sample.finite(number),
        nation: sample.u8(),
        level: sample.u16(),
        hp_pct: sample.number(0, 100) as u8,
        state: sample.u32(),
        appearance: sample.list(16, |_| sample.u16()),
        equipment: sample.equipment(),
        zone_object: sample.present().then(|| sample.u32()),
        form: sample.present().then(|| sample.u32()),
        player: is_player.then(|| PlayerLooks {
            race: sample.u16(),
            class: sample.u16(),
        }),
        wear: sample.wear(),
        social: is_player.then(|| sample.social(character)),
        standing: (is_player && sample.present()).then(|| Standing {
            title: sample.u16(),
            flags: sample.u8() & 1,
        }),
        companion: (kind == EntityKind::Npc && sample.present()).then(|| EntityCompanion {
            owner: sample.u32(),
            role: sample.choose(&[CompanionRole::Familiar, CompanionRole::Guard]),
            kind: sample.u16(),
        }),
        reach_radius: (matches!(kind, EntityKind::Npc | EntityKind::Monster) && sample.present())
            .then(|| sample.number(0, 100) as f32),
        arrival: (is_player && sample.present())
            .then(|| sample.choose(&[ArrivalKind::Respawn, ArrivalKind::Enter])),
        npc_type: (matches!(kind, EntityKind::Npc | EntityKind::Monster) && sample.present())
            .then(|| sample.u8()),
    }
}

fn notice(sample: Sample, character: char, localized: bool) -> Notice {
    Notice {
        kind: "n".repeat(sample.number(1, 32) as usize),
        text: localized.then(|| sample.text(128, character)),
        args: sample.list(8, |_| sample.text(64, character)),
        literal: (!localized).then(|| sample.text(512, character)),
        from: sample.present().then(|| sample.text(32, character)),
    }
}

fn client_messages(sample: Sample, character: char, number: f32) -> Vec<ClientMessage> {
    let entity = sample.u32();
    let zone = sample.u16();
    vec![
        ClientMessage::Ticket(Ticket {
            ticket: sample.list(32, |_| sample.u8()),
        }),
        ClientMessage::CreateCharacter(CreateCharacter {
            slot: sample.u8(),
            name: sample.text(32, character),
            nation: sample.u8(),
            race: sample.u16(),
            class: sample.u16(),
            appearance: sample.list(16, |_| sample.u16()),
            stats: sample.list(16, |index| CreationStat {
                id: sample.u16().wrapping_add(index as u16),
                points: sample.u16(),
            }),
        }),
        ClientMessage::DeleteCharacter(DeleteCharacter {
            id: sample.u64(),
            confirm_name: sample.text(32, character),
        }),
        ClientMessage::SelectCharacter(SelectCharacter { id: sample.u64() }),
        ClientMessage::ZoneReady(ZoneReady { zone }),
        ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}),
        ClientMessage::Logout(Logout {}),
        ClientMessage::MoveInput(MoveInput {
            seq: sample.u16(),
            tick: sample.u32(),
            position: [sample.finite(number); 3],
            heading: sample.finite(number),
            mode: sample.choose(&[MoveMode::Stop, MoveMode::Walk, MoveMode::Run, MoveMode::Back]),
            speed: sample
                .present()
                .then(|| sample.finite(number).clamp(-100.0, 100.0)),
        }),
        ClientMessage::Interact(Interact { target: entity }),
        ClientMessage::Emote(Emote { action: sample.u16() }),
        ClientMessage::Posture(Posture {
            sitting: sample.present(),
        }),
        ClientMessage::ChatSend(ChatSend {
            channel: channel(sample),
            to: sample.present().then(|| sample.text(32, character)),
            text: sample.text(512, character),
        }),
        ClientMessage::WhisperBlock(WhisperBlock {
            blocked: sample.present(),
        }),
        ClientMessage::GmCommand(GmCommand {
            line: sample.text(256, character),
        }),
    ]
}

fn channel(sample: Sample) -> ChatChannel {
    use ChatChannel::*;
    sample.choose(&[
        Say, Shout, Whisper, Nation, Gm, Party, Clan, Alliance, Command, Stall,
    ])
}

fn server_messages(sample: Sample, character: char, number: f32) -> Vec<ServerMessage> {
    let id = sample.u32();
    let zone = sample.u16();
    let heading = sample.finite(number);
    let position = [heading; 3];
    let hp_pct = sample.number(0, 100) as u8;
    let kind = sample.choose(&[
        EntityKind::Npc,
        EntityKind::Item,
        EntityKind::Monster,
        EntityKind::Player,
    ]);
    let result = match sample {
        Sample::Min => CreateCharacterReason::NameTaken,
        Sample::MinPresent | Sample::Max => CreateCharacterReason::Ok,
        Sample::Random(_) => sample.choose(&[
            CreateCharacterReason::Ok,
            CreateCharacterReason::NameTaken,
            CreateCharacterReason::NameInvalid,
            CreateCharacterReason::SlotUsed,
            CreateCharacterReason::NotAllowed,
        ]),
    };
    vec![
        ServerMessage::CharacterList(CharacterList {
            slots: sample.list(16, |index| {
                (sample.present() || index % 2 == 0).then(|| summary(sample, character))
            }),
            last_winner: sample.u8(),
        }),
        ServerMessage::CreateCharacterResult(CreateCharacterResult {
            result,
            summary: (result == CreateCharacterReason::Ok).then(|| summary(sample, character)),
        }),
        ServerMessage::DeleteCharacterResult(DeleteCharacterResult {
            result: sample.choose(&[
                DeleteCharacterReason::Ok,
                DeleteCharacterReason::NameMismatch,
                DeleteCharacterReason::NotFound,
                DeleteCharacterReason::LevelTooHigh,
                DeleteCharacterReason::NotAllowed,
            ]),
        }),
        ServerMessage::EnterWorld(EnterWorld {
            zone,
            position,
            heading,
            self_state: char_state(sample, character),
            tick: sample.u32(),
            tick_rate: sample.u16(),
            time_of_day: heading,
            entity: id,
        }),
        ServerMessage::LogoutCountdown(LogoutCountdown {
            seconds: sample.u16(),
        }),
        ServerMessage::ZoneEntered(ZoneEntered { zone }),
        ServerMessage::MoveCorrection(MoveCorrection {
            seq: sample.u16(),
            position,
            heading,
        }),
        ServerMessage::EntitySpawn(entity_spawn(sample, character, kind, number)),
        ServerMessage::EntityDespawn(EntityDespawn {
            id,
            reason: sample.choose(&[
                EntityDespawnReason::OutOfRange,
                EntityDespawnReason::Left,
                EntityDespawnReason::Died,
                EntityDespawnReason::Zone,
            ]),
        }),
        ServerMessage::EntityMove(EntityMove {
            id,
            tick: sample.u32(),
            position,
            heading,
            mode: sample.choose(&[MoveMode::Stop, MoveMode::Walk, MoveMode::Run, MoveMode::Back]),
            speed: sample.present().then(|| heading.clamp(-100.0, 100.0)),
        }),
        ServerMessage::EntityState(EntityState {
            id,
            hp_pct,
            state: sample.u32(),
        }),
        ServerMessage::ZoneChange(ZoneChange {
            zone,
            position,
            heading,
        }),
        ServerMessage::Teleport(Teleport { position, heading }),
        ServerMessage::TimeOfDay(TimeOfDay {
            time: sample.u32(),
            year: sample.u16(),
            month: sample.u8(),
            day: sample.u8(),
            weather: sample.u16(),
            intensity: hp_pct,
        }),
        ServerMessage::SelfStats(SelfStats {
            hp: sample.u32(),
            hp_max: sample.u32(),
            mp: sample.u32(),
            mp_max: sample.u32(),
            stats: sample.stats(),
            experience: sample.u64(),
            hp_source: sample.present().then_some(id),
            attack_interval: sample.present().then(|| sample.number(1, 6000) as f32 / 10.0),
            attack_reach: sample.present().then(|| sample.number(0, 1000) as f32 / 10.0),
            attack_centre_limit: sample.present().then(|| sample.number(0, 10000) as f32 / 10.0),
        }),
        ServerMessage::EntityAction(EntityAction {
            id,
            action: sample.u16(),
            target: sample.present().then_some(id),
        }),
        ServerMessage::LevelChange(LevelChange {
            id,
            level: sample.u16(),
            own: sample.present().then(|| LevelExperience {
                experience: sample.u64(),
                experience_next: sample.u64(),
            }),
        }),
        ServerMessage::EntityLooks(EntityLooks {
            id,
            appearance: sample.list(16, |_| sample.u16()),
            equipment: sample.equipment(),
            form: sample.u32(),
            wear: sample.wear(),
        }),
        ServerMessage::ExperienceBonus(ExperienceBonus {
            id,
            times: sample.number(2, 10_000) as u16,
        }),
        ServerMessage::EventEffect(EventEffect {
            id,
            event: sample.text(64, character),
        }),
        ServerMessage::ChatReceive(ChatReceive {
            channel: channel(sample),
            from_id: sample.present().then_some(id),
            from: sample.text(32, character),
            text: sample.text(512, character),
            sender: sample.present().then(|| ChatSender {
                nation: sample.u8(),
                gm: true,
            }),
            to: sample.present().then(|| sample.text(32, character)),
        }),
        ServerMessage::ChatFail(ChatFail {
            reason: sample.choose(&[
                ChatFailReason::NoSuchPlayer,
                ChatFailReason::Muted,
                ChatFailReason::RateLimited,
                ChatFailReason::TooLong,
                ChatFailReason::Blocked,
                ChatFailReason::NoChannel,
            ]),
        }),
        ServerMessage::Notice(notice(sample, character, sample.present())),
        ServerMessage::GmResult(GmResult {
            ok: sample.present(),
            text: sample.text(1024, character),
        }),
    ]
}

proptest! {
    #[test]
    fn t_msg_01_m5_round_trips_at_bounds_and_with_random_values(
        seed in any::<u64>(),
        character in any::<char>(),
        number in any::<f32>().prop_filter("finite", |number| number.is_finite()),
    ) {
        let m5_ids = |ids: &[u16]| {
            ids.iter().copied().filter(|id| matches!(id >> 8, 2..=4 | 6)).collect::<Vec<_>>()
        };
        for sample in [Sample::Min, Sample::MinPresent, Sample::Random(seed), Sample::Max] {
            let client = client_messages(sample, character, number);
            let server = server_messages(sample, character, number);
            prop_assert_eq!(
                client.iter().map(ClientMessage::id).collect::<Vec<_>>(),
                m5_ids(ClientMessage::IDS),
            );
            prop_assert_eq!(
                server.iter().map(ServerMessage::id).collect::<Vec<_>>(),
                m5_ids(ServerMessage::IDS),
            );
            for message in client {
                let id = message.id();
                let body = message.encode(0)?;
                prop_assert!(body.len() <= message.max_body_len());
                prop_assert_eq!(ClientMessage::decode(id, &body, 0)?, message);
            }
            for message in server {
                let id = message.id();
                let body = message.encode(0)?;
                prop_assert!(body.len() <= message.max_body_len());
                prop_assert_eq!(ServerMessage::decode(id, &body, 0)?, message);
            }
        }
    }
}

#[test]
fn t_msg_04_all_ids_and_states_and_ses_030_transitions() {
    use SessionState::*;
    const STATES: [SessionState; 8] = [
        Hello,
        Login,
        ServerSelect,
        Ticket,
        CharacterSelect,
        Entering,
        InWorld,
        ZoneLoading,
    ];
    let character_select = &[Ticket, CharacterSelect];
    let login = &[Login, ServerSelect];
    let loading = &[Entering, ZoneLoading];
    let in_world = &[InWorld];
    let server_world = &[InWorld, Entering, ZoneLoading];

    for id in 0..=u16::MAX {
        let client_states: Option<&[SessionState]> = match id {
            1 | 4..=6 => Some(&STATES),
            0x0101 | 0x0104 | 0x0106 | 0x0108 => Some(login),
            0x0201 | 0x0203 | 0x0205 | 0x0207 => Some(character_select),
            0x0209 => Some(loading),
            0x0501..=0x0503 | 0x0506 | 0x0508 => Some(in_world),
            // MSG-003 (Q-1684, Q-1686): also valid while the first or a later zone loads.
            0x020a => Some(&[InWorld, Entering, ZoneLoading][..]),
            0x020b | 0x0301 | 0x030b | 0x030c | 0x030f | 0x0401 | 0x0405 | 0x0601 => Some(in_world),
            0x0703..=0x0706
            | 0x0708
            | 0x0709
            | 0x0711
            | 0x0713
            | 0x0721
            | 0x0723
            | 0x0724
            | 0x0726
            | 0x0727
            | 0x0740
            | 0x0742
            | 0x0744
            | 0x0746
            | 0x0747
            | 0x0751
            | 0x0760 => Some(in_world),
            0x0801..=0x0808 => Some(in_world),
            0x0a02
            | 0x0a04..=0x0a05
            | 0x0a07
            | 0x0a14
            | 0x0a19
            | 0x0a1b
            | 0x0a23
            | 0x0a30
            | 0x0a32
            | 0x0a37..=0x0a3a
            | 0x0a40
            | 0x0a50
            | 0x0a52..=0x0a53
            | 0x0a55
            | 0x0a57
            | 0x0b01
            | 0x0b03
            | 0x0b05..=0x0b0b
            | 0x0b10
            | 0x0b12..=0x0b13
            | 0x0b20
            | 0x0b22..=0x0b24
            | 0x0b30
            | 0x0b32..=0x0b35
            | 0x0b37
            | 0x0b40
            | 0x0b42
            | 0x0b43
            | 0x0b50
            | 0x0b52..=0x0b54
            | 0x0c10
            | 0x0c12
            | 0x0c13
            | 0x0c15
            | 0x0c16
            | 0x0c21
            | 0x0c23
            | 0x0c25..=0x0c27
            | 0x0c30..=0x0c35
            | 0x0c41
            | 0x0c50
            | 0x0e01
            | 0x0e03 => Some(in_world),
            0x0d05 | 0x0d23 | 0x0d28 | 0x0d30 | 0x0d32 | 0x0d33 | 0x0d35 | 0x0d36 | 0x0d3a | 0x0d3c
            | 0x0d3d | 0x0d40 | 0x0d43 | 0x0d45 | 0x0d47 | 0x0d51 | 0x0d53 | 0x0d55 | 0x0d57 | 0x0d59
            | 0x0d71 | 0x0d75 => Some(in_world),
            0x0906
            | 0x090a
            | 0x090c
            | 0x090e
            | 0x0f01..=0x0f05
            | 0x0f08
            | 0x0f0a..=0x0f0b
            | 0x0f20
            | 0x0f22
            | 0x0f24
            | 0x1002..=0x1003
            | 0x1011
            | 0x1013..=0x1014
            | 0x1040
            | 0x1042..=0x1044
            | 0x1101
            | 0x1103..=0x1105 => Some(in_world),
            _ => None,
        };
        let server_states: Option<&[SessionState]> = match id {
            2..=7 => Some(&STATES),
            0x0102 | 0x0103 | 0x0105 | 0x0107 | 0x0109 => Some(login),
            0x0202 | 0x0204 | 0x0206 => Some(character_select),
            0x0208 => Some(&[Entering]),
            0x020c => Some(in_world),
            0x020d => Some(in_world),
            0x0504 | 0x0505 | 0x0507 | 0x0509 => Some(server_world),
            0x0302..=0x030a | 0x030d | 0x030e | 0x0310 | 0x0311 | 0x0312 | 0x0402..=0x0404 | 0x0602 => {
                Some(server_world)
            }
            0x0701 | 0x0702 | 0x0707 | 0x0710 | 0x0712 | 0x0714 | 0x0715 | 0x0720 | 0x0722 | 0x0725
            | 0x0727 | 0x0730 | 0x0741 | 0x0743 | 0x0745 | 0x0750 | 0x0752 | 0x0753 => Some(server_world),
            0x0810..=0x081c => Some(server_world),
            0x0a01
            | 0x0a03
            | 0x0a05..=0x0a06
            | 0x0a15
            | 0x0a18
            | 0x0a1a
            | 0x0a1c
            | 0x0a20..=0x0a22
            | 0x0a24..=0x0a26
            | 0x0a31
            | 0x0a33..=0x0a36
            | 0x0a3b..=0x0a3f
            | 0x0a41..=0x0a42
            | 0x0a51
            | 0x0a54
            | 0x0a56
            | 0x0a58
            | 0x0b02
            | 0x0b04
            | 0x0b0c..=0x0b0f
            | 0x0b11
            | 0x0b21
            | 0x0b25
            | 0x0b31
            | 0x0b36
            | 0x0b41
            | 0x0b44
            | 0x0b51
            | 0x0b55
            | 0x0b60
            | 0x0c01
            | 0x0c02
            | 0x0c11
            | 0x0c14
            | 0x0c17
            | 0x0c20
            | 0x0c22
            | 0x0c24
            | 0x0c36..=0x0c38
            | 0x0c40
            | 0x0c51
            | 0x0e02
            | 0x0e04
            | 0x1030
            | 0x1120 => Some(server_world),
            0x0d01 | 0x0d02 | 0x0d03 | 0x0d04 | 0x0d06 | 0x0d07 | 0x0d08 | 0x0d0a | 0x0d0b | 0x0d10
            | 0x0d20 | 0x0d21 | 0x0d22 | 0x0d24 | 0x0d29 | 0x0d31 | 0x0d34 | 0x0d37 | 0x0d38 | 0x0d39
            | 0x0d3b | 0x0d3c | 0x0d3e | 0x0d41 | 0x0d42 | 0x0d44 | 0x0d46 | 0x0d47 | 0x0d50 | 0x0d52
            | 0x0d54 | 0x0d56 | 0x0d58 | 0x0d5a | 0x0d70 | 0x0d72 | 0x0d73 | 0x0d74 | 0x0d76 => {
                Some(server_world)
            }
            0x0901..=0x0905
            | 0x0907..=0x0909
            | 0x090b
            | 0x090d
            | 0x0f06..=0x0f07
            | 0x0f09
            | 0x0f0c
            | 0x0f21
            | 0x0f23
            | 0x0f25
            | 0x1001
            | 0x1003
            | 0x1010
            | 0x1012
            | 0x1014
            | 0x1020
            | 0x1041
            | 0x1045..=0x1046
            | 0x1102 => Some(server_world),
            _ => None,
        };
        assert_eq!(
            client_message_info(id).map(|info| info.states),
            client_states,
            "ID {id:#06x}"
        );
        assert_eq!(
            server_message_info(id).map(|info| info.states),
            server_states,
            "ID {id:#06x}"
        );
        for state in STATES {
            for left_world in [false, true] {
                let expected = match client_states {
                    Some(allowed) if allowed.contains(&state) => StateCheck::Accept,
                    Some([InWorld] | [InWorld, Entering, ZoneLoading])
                        if matches!(state, Entering | ZoneLoading)
                            || (state == CharacterSelect && left_world) =>
                    {
                        StateCheck::DropAndCount
                    }
                    _ => StateCheck::ProtocolError,
                };
                assert_eq!(
                    check_client_state(id, state, left_world),
                    expected,
                    "ID {id:#06x}, state {state:?}, left_world={left_world}",
                );
            }
        }
        for role in [Role::Login, Role::World] {
            let expected = match id {
                0x0002 => Some(if role == Role::Login { Login } else { Ticket }),
                0x0102 => Some(ServerSelect),
                0x0202 => Some(CharacterSelect),
                0x0208 => Some(Entering),
                0x020d => Some(InWorld),
                0x0307 => Some(ZoneLoading),
                _ => None,
            };
            assert_eq!(
                state_after_server_message(id, role),
                expected,
                "ID {id:#06x}, {role:?}"
            );
            if let Some(target) = expected {
                assert!(server_message_info(id).unwrap().states.contains(&target));
            }
        }
    }
}

#[test]
fn lim_011_and_net_032_metadata_for_all_catalogue_ids() {
    for (info, client) in ClientMessage::IDS
        .iter()
        .filter_map(|&id| client_message_info(id))
        .map(|info| (info, true))
        .chain(
            ServerMessage::IDS
                .iter()
                .filter_map(|&id| server_message_info(id))
                .map(|info| (info, false)),
        )
    {
        let expected_class = match info.id {
            0x0301 => MessageClass::Movement,
            0x0401 | 0x0405 | 0x090c | 0x0c33 => MessageClass::Chat,
            0x0d3c | 0x0d40 | 0x0d47 if client => MessageClass::Chat,
            0x0d00..=0x0dff if client => MessageClass::War,
            0x0501..=0x0503 | 0x0506 | 0x0508 | 0x0801..=0x0804 | 0x0906 => MessageClass::Combat,
            0x0601 => MessageClass::Gm,
            0x0700..=0x07ff | 0x090a | 0x0f00..=0x11ff if client => MessageClass::Items,
            0x0a00..=0x0cff | 0x0e03 if client => MessageClass::Social,
            _ => MessageClass::Other,
        };
        assert_eq!(info.class, expected_class, "{}", info.name);
        assert_eq!(
            info.reliable,
            !matches!(info.id, 0x0305 | 0x0a3c | 0x0a3f), // MSG-001 (Q-1244)
            "{}",
            info.name
        );
    }
}

#[test]
fn msg_010_entity_state_flags_use_spec_bits() {
    use entity_state_bits::*;
    let flags = [
        DEAD,
        SITTING,
        HIDDEN,
        GM,
        PROTECTED,
        STUNNED,
        ROOTED,
        SILENCED,
        OPEN,
        PARTY_LEADER,
        IN_PARTY,
    ];
    for (bit, flag) in flags.into_iter().enumerate() {
        assert_eq!(flag, 1 << bit);
    }
    assert_eq!(RECRUIT_MASK, 0x1800);
    assert_eq!(
        [RECRUIT_NONE, RECRUIT_SEEKING, RECRUIT_RECRUITING],
        [0, 0x0800, 0x1000]
    );
    let entity = EntityState {
        id: 7,
        hp_pct: 98,
        state: IN_PARTY | RECRUIT_RECRUITING | (1 << 31),
    };
    let message = ServerMessage::EntityState(entity);
    assert_eq!(message.encode(0).unwrap(), [7, 0, 0, 0, 98, 0, 0x14, 0, 0x80]);
}

#[test]
fn msg_001_enter_world_keeps_char_state_social_before_the_fixed_suffix() {
    let enter = EnterWorld {
        zone: 9,
        position: [1.0, 2.0, 3.0],
        heading: 4.0,
        self_state: char_state(Sample::Min, 'a'),
        tick: 0x1122_3301,
        tick_rate: 50,
        time_of_day: 12.0,
        entity: 0x8877_6655,
    };
    let message = ServerMessage::EnterWorld(enter.clone());
    let mut body = message.encode(0).unwrap();
    let suffix = body.len() - 14;
    assert_eq!(
        &body[suffix..],
        &[
            1, 0x33, 0x22, 0x11, 50, 0, 0, 0, 0x40, 0x41, 0x55, 0x66, 0x77, 0x88
        ]
    );
    assert_eq!(body.len(), 18 + 23 + 16 + 2 + 16 + 4 + 14);
    assert_eq!(ServerMessage::decode(0x0208, &body, 0).unwrap(), message);
    assert!(ServerMessage::decode(0x0208, &body[..body.len() - 1], 0).is_err());
    body.insert(suffix, 0);
    assert_eq!(ServerMessage::decode(0x0208, &body, 0).unwrap(), message);
    let social = SocialTag {
        clan: None,
        mark: 0x3412,
        room: None,
    };
    let mut with_social = enter;
    with_social.self_state.social = Some(social);
    let with_social = ServerMessage::EnterWorld(with_social);
    let encoded = with_social.encode(0).unwrap();
    assert_eq!(&encoded[suffix..suffix + 5], &[1, 0, 0x12, 0x34, 0]);
    assert_eq!(&encoded[suffix + 5..], &body[suffix + 1..]);
    assert_eq!(ServerMessage::decode(0x0208, &encoded, 0).unwrap(), with_social);
}

#[test]
fn t_msg_03_level_posture_notice_whisper_and_experience_bounds() {
    for own in [
        None,
        Some(LevelExperience {
            experience: u64::MAX,
            experience_next: u64::MAX,
        }),
    ] {
        let message = ServerMessage::LevelChange(LevelChange {
            id: u32::MAX,
            level: u16::MAX,
            own,
        });
        let body = message.encode(0).unwrap();
        assert_eq!(ServerMessage::decode(0x030e, &body, 0).unwrap(), message);
        assert!(ServerMessage::decode(0x030e, &body[..body.len() - 1], 0).is_err());
    }
    for value in [false, true] {
        for message in [
            ClientMessage::Posture(Posture { sitting: value }),
            ClientMessage::WhisperBlock(WhisperBlock { blocked: value }),
        ] {
            assert_eq!(
                ClientMessage::decode(message.id(), &[u8::from(value)], 0).unwrap(),
                message
            );
            assert_eq!(
                ClientMessage::decode(message.id(), &[2], 0).unwrap_err().reason,
                WireError::InvalidBool(2)
            );
            assert!(ClientMessage::decode(message.id(), &[], 0).is_err());
        }
    }
    for times in [1_u16, 2, 10_000, 10_001] {
        let message = ServerMessage::ExperienceBonus(ExperienceBonus { id: 7, times });
        let bytes = [7_u32.to_le_bytes().as_slice(), &times.to_le_bytes()].concat();
        let decoded = ServerMessage::decode(0x0311, &bytes, 0);
        if [2, 10_000].contains(&times) {
            assert_eq!(decoded.unwrap(), message);
            assert_eq!(message.encode(0).unwrap(), bytes);
        } else {
            assert!(message.encode(0).is_err());
            assert!(matches!(
                decoded.unwrap_err().reason,
                WireError::InvalidField { field: "times", .. }
            ));
        }
    }

    for localized in [false, true] {
        for sample in [Sample::Min, Sample::Max] {
            let message = ServerMessage::Notice(notice(sample, '🦀', localized));
            let body = message.encode(0).unwrap();
            assert_eq!(ServerMessage::decode(0x0404, &body, 0).unwrap(), message);
            assert!(ServerMessage::decode(0x0404, &body[..body.len() - 1], 0).is_err());
        }
    }
    let mut combined = notice(Sample::Max, '🦀', true);
    combined.literal = Some("🦀".repeat(128));
    let message = ServerMessage::Notice(combined.clone());
    let body = message.encode(0).unwrap();
    assert_eq!(ServerMessage::decode(0x0404, &body, 0).unwrap(), message);
    assert!(ServerMessage::decode(0x0404, &body[..body.len() - 1], 0).is_err());
    combined.literal = Some("x".repeat(513));
    assert!(ServerMessage::Notice(combined).encode(0).is_err());

    let body = [1, 0, b'n', 0, 0, 0, 0, 0];
    assert!(matches!(
        ServerMessage::decode(0x0404, &body, 0).unwrap_err().reason,
        WireError::InvalidField {
            field: "text/literal",
            ..
        },
    ));
    let mut empty = notice(Sample::Min, 'a', false);
    empty.literal = None;
    assert!(ServerMessage::Notice(empty).encode(0).is_err());
    for kind in ["", "Upper", "a-b", "🦀", &"a".repeat(33)] {
        let mut invalid = notice(Sample::Min, 'a', false);
        invalid.kind = kind.into();
        assert!(ServerMessage::Notice(invalid).encode(0).is_err());
        let body = [
            (kind.len() as u16).to_le_bytes().as_slice(),
            kind.as_bytes(),
            &[0, 0, 0, 1, 0, 0, 0],
        ]
        .concat();
        assert!(ServerMessage::decode(0x0404, &body, 0).is_err());
    }
}

#[test]
fn t_msg_05_speed_presence_bounds_and_nonfinite_rejection() {
    for speed in [None, Some(-100.0), Some(0.0), Some(100.0)] {
        let input = ClientMessage::MoveInput(MoveInput {
            seq: 9,
            tick: 10,
            position: [1.0, 2.0, 3.0],
            heading: 4.0,
            mode: MoveMode::Walk,
            speed,
        });
        let update = ServerMessage::EntityMove(EntityMove {
            id: 8,
            tick: 10,
            position: [1.0, 2.0, 3.0],
            heading: 4.0,
            mode: MoveMode::Walk,
            speed,
        });
        let input_body = input.encode(0).unwrap();
        let update_body = update.encode(0).unwrap();
        assert_eq!(ClientMessage::decode(0x0301, &input_body, 0).unwrap(), input);
        assert_eq!(ServerMessage::decode(0x0305, &update_body, 0).unwrap(), update);
    }
    for speed in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -100.1, 100.1] {
        let mut input = MoveInput {
            seq: 9,
            tick: 10,
            position: [1.0, 2.0, 3.0],
            heading: 4.0,
            mode: MoveMode::Walk,
            speed: Some(0.0),
        };
        let mut update = EntityMove {
            id: 8,
            tick: 10,
            position: [1.0, 2.0, 3.0],
            heading: 4.0,
            mode: MoveMode::Walk,
            speed: Some(0.0),
        };
        let mut input_body = ClientMessage::MoveInput(input.clone()).encode(0).unwrap();
        let mut update_body = ServerMessage::EntityMove(update.clone()).encode(0).unwrap();
        for body in [&mut input_body, &mut update_body] {
            let speed_offset = body.len() - 4;
            body[speed_offset..].copy_from_slice(&speed.to_le_bytes());
        }
        input.speed = Some(speed);
        update.speed = Some(speed);
        let expected = if speed.is_finite() {
            WireError::InvalidField {
                field: "speed",
                reason: "outside the inclusive range",
            }
        } else {
            WireError::NonFinite
        };
        assert_eq!(
            ClientMessage::decode(0x0301, &input_body, 0).unwrap_err().reason,
            expected
        );
        assert_eq!(
            ServerMessage::decode(0x0305, &update_body, 0).unwrap_err().reason,
            expected
        );
        assert_eq!(
            ClientMessage::MoveInput(input).encode(0).unwrap_err().reason,
            expected
        );
        assert_eq!(
            ServerMessage::EntityMove(update).encode(0).unwrap_err().reason,
            expected
        );
    }
}

#[test]
fn t_msg_07_looks_and_spawn_optional_fields() {
    for sample in [Sample::Min, Sample::MinPresent, Sample::Max] {
        let looks = ServerMessage::EntityLooks(EntityLooks {
            id: sample.u32(),
            appearance: sample.list(16, |_| sample.u16()),
            equipment: sample.equipment(),
            form: sample.u32(),
            wear: sample.wear(),
        });
        assert_eq!(
            ServerMessage::decode(0x0310, &looks.encode(0).unwrap(), 0).unwrap(),
            looks
        );
        for kind in [EntityKind::Npc, EntityKind::Player] {
            for (zone_object, form) in [
                (None, None),
                (Some(0), None),
                (None, Some(7)),
                (Some(u32::MAX), Some(u32::MAX)),
            ] {
                let mut spawn = entity_spawn(sample, 'a', kind, 0.0);
                spawn.zone_object = zone_object;
                spawn.form = form;
                let message = ServerMessage::EntitySpawn(spawn);
                assert_eq!(
                    ServerMessage::decode(0x0303, &message.encode(0).unwrap(), 0).unwrap(),
                    message
                );
            }
        }
    }
}

#[test]
fn t_msg_09_equipment_and_spawn_presence_validation() {
    for sample in [Sample::Min, Sample::Max] {
        let summary = ServerMessage::CreateCharacterResult(CreateCharacterResult {
            result: CreateCharacterReason::Ok,
            summary: Some(summary(sample, 'a')),
        });
        let spawn = ServerMessage::EntitySpawn(entity_spawn(sample, 'a', EntityKind::Npc, 0.0));
        let looks = ServerMessage::EntityLooks(EntityLooks {
            id: 0,
            appearance: sample.list(16, |_| sample.u16()),
            equipment: sample.equipment(),
            form: 0,
            wear: None,
        });
        for (message, count_at) in [(summary, 23), (spawn, 37), (looks, 6)] {
            let encoded = message.encode(0).unwrap();
            assert_eq!(ServerMessage::decode(message.id(), &encoded, 0).unwrap(), message);
            if matches!(sample, Sample::Min) {
                let mut oversized = encoded.clone();
                oversized[count_at..count_at + 2].copy_from_slice(&33_u16.to_le_bytes());
                assert_eq!(
                    ServerMessage::decode(message.id(), &oversized, 0)
                        .unwrap_err()
                        .reason,
                    WireError::Bound { actual: 33, max: 32 },
                );
                // A slot repeated in either half of the slot range, the range's ends included.
                for slot in [0, 3, 127, 128, 200, 255] {
                    let repeated = [
                        &encoded[..count_at],
                        &[2, 0, slot, 0, 0, 0, 0, slot, 1, 0, 0, 0],
                        &encoded[count_at + 2..],
                    ]
                    .concat();
                    let stats = allocation_counter::measure(|| {
                        assert_eq!(
                            ServerMessage::decode(message.id(), &repeated, 0)
                                .unwrap_err()
                                .reason,
                            WireError::DuplicateSlot(slot),
                        );
                    });
                    assert_eq!(stats.count_total, 0);
                }
                // Distinct slots in both halves are accepted.
                let distinct = [
                    &encoded[..count_at],
                    &[
                        4, 0, 0, 0, 0, 0, 0, 127, 0, 0, 0, 0, 128, 0, 0, 0, 0, 255, 0, 0, 0, 0,
                    ],
                    &encoded[count_at + 2..],
                ]
                .concat();
                assert!(ServerMessage::decode(message.id(), &distinct, 0).is_ok());
            }
        }
    }

    let npc = entity_spawn(Sample::Min, 'a', EntityKind::Npc, 0.0);
    let player = entity_spawn(Sample::Min, 'a', EntityKind::Player, 0.0);
    for (valid, kind) in [
        (npc.clone(), EntityKind::Player),
        (player.clone(), EntityKind::Npc),
    ] {
        let mut body = ServerMessage::EntitySpawn(valid.clone()).encode(0).unwrap();
        body[4] = kind as u8;
        assert!(matches!(
            ServerMessage::decode(0x0303, &body, 0).unwrap_err().reason,
            WireError::InvalidField { field: "player", .. },
        ));
        assert!(
            ServerMessage::EntitySpawn(EntitySpawn { kind, ..valid })
                .encode(0)
                .is_err()
        );
    }
    let mut npc_body = ServerMessage::EntitySpawn(npc).encode(0).unwrap();
    let npc_social = npc_body.len() - 3;
    npc_body.splice(npc_social..npc_social + 1, [1, 0, 0, 0, 0]);
    let mut player_body = ServerMessage::EntitySpawn(player).encode(0).unwrap();
    let player_social = player_body.len() - 7;
    player_body.splice(player_social..player_social + 5, [0]);
    for body in [&npc_body, &player_body] {
        assert!(matches!(
            ServerMessage::decode(0x0303, body, 0).unwrap_err().reason,
            WireError::InvalidField { field: "social", .. },
        ));
    }
}

fn assert_encode_refuses_field(message: &ServerMessage, field: &str) {
    let mut out = vec![0xaa];
    assert!(matches!(
        message.encode_into(&mut out, 0),
        Err(EncodeError {
            reason: WireError::InvalidField { field: rejected, .. },
            ..
        }) if rejected == field
    ));
    assert_eq!(out, [0xaa]);
}

#[test]
fn q_1473_entity_spawn_arrival_is_trailing_and_player_only() {
    let make = |kind, sample, arrival| {
        ServerMessage::EntitySpawn(EntitySpawn {
            reach_radius: None,
            arrival,
            npc_type: None,
            ..entity_spawn(sample, 'a', kind, 0.0)
        })
    };
    let decode = |body: &[u8]| ServerMessage::decode(0x0303, body, 0);
    for (arrival, wire, seed) in [
        (
            ArrivalKind::Respawn,
            0_u8,
            include_bytes!("../fuzz/corpus/message_decode/audit4_0303_player_arrival_respawn").as_slice(),
        ),
        (
            ArrivalKind::Enter,
            1,
            include_bytes!("../fuzz/corpus/message_decode/audit4_0303_player_arrival_enter").as_slice(),
        ),
    ] {
        for sample in [Sample::Min, Sample::Max] {
            let absent = make(EntityKind::Player, sample, None);
            let legacy = absent.encode(0).unwrap();
            // An older sender stops before both trailing options, or after an absent reach radius.
            assert_eq!(decode(&legacy).unwrap(), absent);
            assert_eq!(decode(&[&legacy[..], &[0]].concat()).unwrap(), absent);
            let present = make(EntityKind::Player, sample, Some(arrival));
            let body = present.encode(0).unwrap();
            assert!(body.len() <= present.max_body_len());
            assert_eq!(body, [&legacy[..], &[0, 1, wire]].concat());
            assert_eq!(decode(&body).unwrap(), present);
            assert!(decode(&body[..body.len() - 1]).is_err());
            assert!(decode(&[&legacy[..], &[0, 1, 2]].concat()).is_err());
            // An absent trailing NPC type may follow (Q-1749); a byte past it may not.
            assert_eq!(decode(&[&body[..], &[0]].concat()).unwrap(), present);
            assert!(decode(&[&body[..], &[0, 0]].concat()).is_err());
        }
        let [id_lo, id_hi, 0, 0, body @ ..] = seed else {
            panic!("invalid seed header");
        };
        assert_eq!(u16::from_le_bytes([*id_lo, *id_hi]), 0x0303);
        let decoded = decode(body).unwrap();
        assert!(matches!(
            decoded,
            ServerMessage::EntitySpawn(ref row) if row.kind == EntityKind::Player && row.arrival == Some(arrival)
        ));
        assert_eq!(decoded.encode(0).unwrap(), body);
    }
    for kind in [EntityKind::Npc, EntityKind::Monster, EntityKind::Item] {
        let absent = make(kind, Sample::Min, None);
        for tail in [[0, 1, 0], [0, 1, 1]] {
            let body = [absent.encode(0).unwrap().as_slice(), &tail].concat();
            assert_decode_refuses_field(absent.id(), &body, "arrival");
        }
        for arrival in [ArrivalKind::Respawn, ArrivalKind::Enter] {
            assert_encode_refuses_field(&make(kind, Sample::Min, Some(arrival)), "arrival");
        }
    }
}

#[test]
fn q_1539_self_stats_attack_interval_is_bounded_and_trailing() {
    let make = |hp_source, attack_interval| {
        ServerMessage::SelfStats(SelfStats {
            hp: 90,
            hp_max: 100,
            mp: 40,
            mp_max: 50,
            stats: vec![StatValue { id: 17, value: 125 }],
            experience: 3,
            hp_source,
            attack_interval,
            attack_reach: None,
            attack_centre_limit: None,
        })
    };
    for (hp_source, interval, seed) in [
        (
            None,
            0.1_f32,
            &include_bytes!("../fuzz/corpus/message_decode/audit5_030a_self_stats_attack_interval_min")[..],
        ),
        (
            Some(7),
            600.0,
            &include_bytes!(
                "../fuzz/corpus/message_decode/audit5_030a_self_stats_attack_interval_max_with_source"
            )[..],
        ),
    ] {
        // Absent, the body is the one without the field (a trailing option ends at EOF).
        let absent = make(hp_source, None);
        let legacy = absent.encode(0).unwrap();
        assert_eq!(ServerMessage::decode(absent.id(), &legacy, 0).unwrap(), absent);
        let present = make(hp_source, Some(interval));
        let body = present.encode(0).unwrap();
        assert_eq!(body, [&legacy[..], &[1], &interval.to_le_bytes()].concat());
        assert_eq!(ServerMessage::decode(present.id(), &body, 0).unwrap(), present);
        for len in legacy.len() + 1..body.len() {
            assert!(ServerMessage::decode(present.id(), &body[..len], 0).is_err());
        }
        assert_eq!(seed[..4], [0x0a, 0x03, 0, 0]);
        let decoded = ServerMessage::decode(present.id(), &seed[4..], 0).unwrap();
        assert_eq!(decoded, present);
        assert_eq!(decoded.encode(0).unwrap(), seed[4..]);
    }
    // An explicit absent tag still decodes.
    let absent = make(None, None);
    let tagged = [absent.encode(0).unwrap().as_slice(), &[0]].concat();
    assert_eq!(ServerMessage::decode(absent.id(), &tagged, 0).unwrap(), absent);
    let with = |interval: f32| {
        [
            absent.encode(0).unwrap().as_slice(),
            &[1],
            &interval.to_le_bytes(),
        ]
        .concat()
    };
    for interval in [0.0_f32, 0.099, 600.5, -1.0] {
        assert_decode_refuses_field(absent.id(), &with(interval), "attack_interval");
        assert_encode_refuses_field(&make(None, Some(interval)), "attack_interval");
    }
    for interval in [f32::NAN, f32::INFINITY] {
        assert!(ServerMessage::decode(absent.id(), &with(interval), 0).is_err());
        assert!(make(None, Some(interval)).encode(0).is_err());
    }
}

#[test]
fn q_1753_self_stats_attack_reach_is_bounded_and_trailing() {
    let make = |hp_source, attack_interval, attack_reach| {
        ServerMessage::SelfStats(SelfStats {
            hp: 90,
            hp_max: 100,
            mp: 40,
            mp_max: 50,
            stats: vec![StatValue { id: 17, value: 125 }],
            experience: 3,
            hp_source,
            attack_interval,
            attack_reach,
            attack_centre_limit: None,
        })
    };
    let decode = |body: &[u8]| ServerMessage::decode(0x030A, body, 0);
    for (hp_source, interval, reach, seed) in [
        (
            None,
            None,
            0.0_f32,
            &include_bytes!("../fuzz/corpus/message_decode/q1753_030a_self_stats_attack_reach_min")[..],
        ),
        (
            Some(7),
            Some(1.5_f32),
            100.0,
            &include_bytes!(
                "../fuzz/corpus/message_decode/q1753_030a_self_stats_attack_reach_max_with_interval"
            )[..],
        ),
    ] {
        // Absent, the body is the one without the field (a trailing option ends at EOF).
        let absent = make(hp_source, interval, None);
        let legacy = absent.encode(0).unwrap();
        assert_eq!(decode(&legacy).unwrap(), absent);
        let present = make(hp_source, interval, Some(reach));
        let body = present.encode(0).unwrap();
        assert!(body.len() <= present.max_body_len());
        // An absent interval before it is written as its absent tag.
        let gap: &[u8] = if interval.is_some() { &[] } else { &[0] };
        assert_eq!(body, [&legacy[..], gap, &[1], &reach.to_le_bytes()].concat());
        assert_eq!(decode(&body).unwrap(), present);
        for len in legacy.len() + gap.len() + 1..body.len() {
            assert!(decode(&body[..len]).is_err());
        }
        // Q-1780: one more byte is the centre limit's absent tag; a byte past it is refused.
        assert_eq!(decode(&[&body[..], &[0]].concat()).unwrap(), present);
        assert!(decode(&[&body[..], &[0, 0]].concat()).is_err());
        assert_eq!(seed[..4], [0x0a, 0x03, 0, 0]);
        let decoded = decode(&seed[4..]).unwrap();
        assert_eq!(decoded, present);
        assert_eq!(decoded.encode(0).unwrap(), seed[4..]);
    }
    // An explicit absent tag after an absent interval still decodes.
    let absent = make(None, None, None);
    let tagged = [absent.encode(0).unwrap().as_slice(), &[0, 0]].concat();
    assert_eq!(decode(&tagged).unwrap(), absent);
    let with = |reach: f32| {
        [
            absent.encode(0).unwrap().as_slice(),
            &[0, 1],
            &reach.to_le_bytes(),
        ]
        .concat()
    };
    assert_eq!(decode(&with(2.5)).unwrap(), make(None, None, Some(2.5)));
    for reach in [-0.001_f32, -1.0, 100.01, 1000.0] {
        assert_decode_refuses_field(absent.id(), &with(reach), "attack_reach");
        assert_encode_refuses_field(&make(None, None, Some(reach)), "attack_reach");
    }
    for reach in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(decode(&with(reach)).is_err());
        assert!(make(None, None, Some(reach)).encode(0).is_err());
    }
}

/// specs/32 0x030A (Q-1780, WLD-080, INP-064): `attack_centre_limit` is a trailing `option<f32>`
/// after `attack_reach`, 0 – 1,000 m (0 = off) and finite on both encode and decode; absent, the
/// body is the one without it, and absent fields before it are written as their absent tags.
#[test]
fn q_1780_self_stats_attack_centre_limit_is_bounded_and_trailing() {
    let make = |hp_source, attack_interval, attack_reach, attack_centre_limit| {
        ServerMessage::SelfStats(SelfStats {
            hp: 90,
            hp_max: 100,
            mp: 40,
            mp_max: 50,
            stats: vec![StatValue { id: 17, value: 125 }],
            experience: 3,
            hp_source,
            attack_interval,
            attack_reach,
            attack_centre_limit,
        })
    };
    let decode = |body: &[u8]| ServerMessage::decode(0x030A, body, 0);
    for (hp_source, interval, reach, limit, seed) in [
        (
            None,
            None,
            None,
            0.0_f32,
            &include_bytes!("../fuzz/corpus/message_decode/q1780_030a_self_stats_attack_centre_limit_min")[..],
        ),
        (
            Some(7),
            Some(1.5_f32),
            Some(100.0_f32),
            1000.0,
            &include_bytes!(
                "../fuzz/corpus/message_decode/q1780_030a_self_stats_attack_centre_limit_max_with_reach"
            )[..],
        ),
    ] {
        let absent = make(hp_source, interval, reach, None);
        let legacy = absent.encode(0).unwrap();
        assert_eq!(decode(&legacy).unwrap(), absent);
        let present = make(hp_source, interval, reach, Some(limit));
        let body = present.encode(0).unwrap();
        assert!(body.len() <= present.max_body_len());
        // Absent interval and reach before it are written as their absent tags.
        let gap: &[u8] = match (interval, reach) {
            (_, Some(_)) => &[],
            (Some(_), None) => &[0],
            (None, None) => &[0, 0],
        };
        assert_eq!(body, [&legacy[..], gap, &[1], &limit.to_le_bytes()].concat());
        assert_eq!(decode(&body).unwrap(), present);
        for len in legacy.len() + gap.len() + 1..body.len() {
            assert!(decode(&body[..len]).is_err());
        }
        assert!(decode(&[&body[..], &[0]].concat()).is_err());
        assert_eq!(seed[..4], [0x0a, 0x03, 0, 0]);
        let decoded = decode(&seed[4..]).unwrap();
        assert_eq!(decoded, present);
        assert_eq!(decoded.encode(0).unwrap(), seed[4..]);
    }
    // An explicit absent tag after absent interval and reach still decodes.
    let absent = make(None, None, None, None);
    let tagged = [absent.encode(0).unwrap().as_slice(), &[0, 0, 0]].concat();
    assert_eq!(decode(&tagged).unwrap(), absent);
    let with = |limit: f32| {
        [
            absent.encode(0).unwrap().as_slice(),
            &[0, 0, 1],
            &limit.to_le_bytes(),
        ]
        .concat()
    };
    for limit in [0.0_f32, 15.0, 1000.0] {
        assert_eq!(decode(&with(limit)).unwrap(), make(None, None, None, Some(limit)));
    }
    for limit in [-0.001_f32, -1.0, 1000.01, 5000.0] {
        assert_decode_refuses_field(absent.id(), &with(limit), "attack_centre_limit");
        assert_encode_refuses_field(&make(None, None, None, Some(limit)), "attack_centre_limit");
    }
    for limit in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(decode(&with(limit)).is_err());
        assert!(make(None, None, None, Some(limit)).encode(0).is_err());
    }
}

#[test]
fn q_1231_entity_spawn_reach_radius_is_bounded_and_trailing() {
    let make = |kind, reach_radius| {
        ServerMessage::EntitySpawn(EntitySpawn {
            reach_radius,
            npc_type: None,
            ..entity_spawn(Sample::Min, 'a', kind, 0.0)
        })
    };
    for (kind, radius, seed) in [
        (
            EntityKind::Npc,
            0.0_f32,
            include_bytes!("../fuzz/corpus/message_decode/audit_0303_npc_reach_radius"),
        ),
        (
            EntityKind::Monster,
            100.0,
            include_bytes!("../fuzz/corpus/message_decode/audit_0303_monster_reach_radius"),
        ),
    ] {
        let absent = make(kind, None);
        let legacy = absent.encode(0).unwrap();
        assert_eq!(ServerMessage::decode(absent.id(), &legacy, 0).unwrap(), absent);
        let present = make(kind, Some(radius));
        let body = present.encode(0).unwrap();
        assert_eq!(body, [&legacy[..], &[1], &radius.to_le_bytes()].concat());
        assert_eq!(ServerMessage::decode(present.id(), &body, 0).unwrap(), present);
        for len in legacy.len() + 1..body.len() {
            assert!(ServerMessage::decode(present.id(), &body[..len], 0).is_err());
        }
        let decoded = ServerMessage::decode(present.id(), &seed[4..], 0).unwrap();
        assert!(
            matches!(decoded, ServerMessage::EntitySpawn(ref row) if row.kind == kind && row.reach_radius == Some(radius))
        );
        assert_eq!(decoded.encode(0).unwrap(), seed[4..]);
    }
    for radius in [-0.25_f32, 100.25, f32::NAN, f32::INFINITY] {
        let npc = make(EntityKind::Npc, None);
        let body = [npc.encode(0).unwrap().as_slice(), &[1], &radius.to_le_bytes()].concat();
        assert!(ServerMessage::decode(npc.id(), &body, 0).is_err());
        assert!(make(EntityKind::Npc, Some(radius)).encode(0).is_err());
    }
    for kind in [EntityKind::Player, EntityKind::Item] {
        let absent = make(kind, None);
        let body = [absent.encode(0).unwrap().as_slice(), &[1], &1.0_f32.to_le_bytes()].concat();
        assert_decode_refuses_field(absent.id(), &body, "reach_radius");
        assert_encode_refuses_field(&make(kind, Some(1.0)), "reach_radius");
    }
}

/// Q-1749 (SVD-010): `EntitySpawn.npc_type` is a trailing option after `arrival`, for NPCs and
/// monsters only. Absent, the body is the one without it; present, it follows an absent reach
/// radius and arrival. A player or item with it is refused on encode and on decode.
#[test]
fn q_1749_entity_spawn_npc_type_is_trailing_and_npc_or_monster_only() {
    let make = |kind, sample, reach_radius, npc_type| {
        ServerMessage::EntitySpawn(EntitySpawn {
            reach_radius,
            arrival: None,
            npc_type,
            ..entity_spawn(sample, 'a', kind, 0.0)
        })
    };
    let decode = |body: &[u8]| ServerMessage::decode(0x0303, body, 0);
    for (kind, npc_type, seed) in [
        (
            EntityKind::Npc,
            21_u8,
            include_bytes!("../fuzz/corpus/message_decode/q1749_0303_npc_type_npc").as_slice(),
        ),
        (
            EntityKind::Monster,
            u8::MAX,
            include_bytes!("../fuzz/corpus/message_decode/q1749_0303_npc_type_monster").as_slice(),
        ),
    ] {
        for sample in [Sample::Min, Sample::Max] {
            let absent = make(kind, sample, None, None);
            let legacy = absent.encode(0).unwrap();
            assert_eq!(decode(&legacy).unwrap(), absent);
            let present = make(kind, sample, None, Some(npc_type));
            let body = present.encode(0).unwrap();
            assert!(body.len() <= present.max_body_len());
            assert_eq!(body, [&legacy[..], &[0, 0, 1, npc_type]].concat());
            assert_eq!(decode(&body).unwrap(), present);
            assert!(decode(&body[..body.len() - 1]).is_err());
            assert!(decode(&[&body[..], &[0]].concat()).is_err());
            // After a present reach radius.
            let radius = make(kind, sample, Some(2.5), Some(npc_type));
            let with_radius = make(kind, sample, Some(2.5), None).encode(0).unwrap();
            assert_eq!(
                radius.encode(0).unwrap(),
                [&with_radius[..], &[0, 1, npc_type]].concat()
            );
            assert_eq!(decode(&radius.encode(0).unwrap()).unwrap(), radius);
        }
        let [id_lo, id_hi, 0, 0, body @ ..] = seed else {
            panic!("invalid seed header");
        };
        assert_eq!(u16::from_le_bytes([*id_lo, *id_hi]), 0x0303);
        let decoded = decode(body).unwrap();
        assert!(matches!(
            decoded,
            ServerMessage::EntitySpawn(ref row) if row.kind == kind && row.npc_type == Some(npc_type)
        ));
        assert_eq!(decoded.encode(0).unwrap(), body);
    }
    for kind in [EntityKind::Player, EntityKind::Item] {
        let absent = make(kind, Sample::Min, None, None);
        let body = [absent.encode(0).unwrap().as_slice(), &[0, 0, 1, 7]].concat();
        assert_decode_refuses_field(absent.id(), &body, "npc_type");
        assert_encode_refuses_field(&make(kind, Sample::Min, None, Some(7)), "npc_type");
    }
}

#[test]
fn msg_001_percentages_are_checked_on_encode_and_decode() {
    let spawn = ServerMessage::EntitySpawn(EntitySpawn {
        hp_pct: 100,
        ..entity_spawn(Sample::Min, 'a', EntityKind::Npc, 0.0)
    });
    let state = ServerMessage::EntityState(EntityState {
        id: 1,
        hp_pct: 100,
        state: 0,
    });
    let time = ServerMessage::TimeOfDay(TimeOfDay {
        time: 0,
        year: 0,
        month: 0,
        day: 0,
        weather: 0,
        intensity: 100,
    });
    let looks = ServerMessage::EntityLooks(EntityLooks {
        id: 1,
        appearance: vec![],
        equipment: vec![],
        form: 0,
        wear: Some(vec![WearEntry {
            slot: 2,
            percent: 100,
        }]),
    });
    for (message, field, wire_offset) in [
        (spawn, "hp_pct", Some(30)),
        (state, "hp_pct", Some(4)),
        (time, "intensity", None),
        (looks, "percent", None),
    ] {
        let mut body = message.encode(0).unwrap();
        let offset = wire_offset.unwrap_or(body.len() - 1);
        assert_eq!(body[offset], 100);
        for percent in [101, u8::MAX] {
            body[offset] = percent;
            assert_decode_refuses_field(message.id(), &body, field);
            let mut invalid = message.clone();
            match &mut invalid {
                ServerMessage::EntitySpawn(value) => value.hp_pct = percent,
                ServerMessage::EntityState(value) => value.hp_pct = percent,
                ServerMessage::TimeOfDay(value) => value.intensity = percent,
                ServerMessage::EntityLooks(value) => value.wear.as_mut().unwrap()[0].percent = percent,
                _ => unreachable!(),
            }
            assert_encode_refuses_field(&invalid, field);
        }
    }
}

#[test]
fn msg_001_spawn_standing_and_companion_are_checked_on_encode_and_decode() {
    let mut npc = entity_spawn(Sample::Min, 'a', EntityKind::Npc, 0.0);
    let message = ServerMessage::EntitySpawn(npc.clone());
    let mut body = message.encode(0).unwrap();
    let standing_tag = body.len() - 2;
    body.splice(standing_tag..standing_tag + 1, [1, 0x34, 0x12, 1]);
    npc.standing = Some(Standing {
        title: 0x1234,
        flags: 1,
    });
    assert_decode_refuses_field(message.id(), &body, "standing");
    assert_encode_refuses_field(&ServerMessage::EntitySpawn(npc), "standing");

    for kind in [EntityKind::Player, EntityKind::Monster, EntityKind::Item] {
        let mut entity = entity_spawn(Sample::Min, 'a', kind, 0.0);
        let message = ServerMessage::EntitySpawn(entity.clone());
        let mut body = message.encode(0).unwrap();
        assert_eq!(body.pop(), Some(0));
        body.extend_from_slice(&[1, 9, 0, 0, 0, CompanionRole::Guard as u8, 0x78, 0x56]);
        entity.companion = Some(EntityCompanion {
            owner: 9,
            role: CompanionRole::Guard,
            kind: 0x5678,
        });
        assert_decode_refuses_field(message.id(), &body, "companion");
        assert_encode_refuses_field(&ServerMessage::EntitySpawn(entity), "companion");
    }
}

fn assert_decode_refuses_field(id: u16, body: &[u8], field: &str) {
    assert!(matches!(
        ServerMessage::decode(id, body, 0),
        Err(DecodeError {
            reason: WireError::InvalidField { field: rejected, .. },
            ..
        }) if rejected == field
    ));
}

#[test]
fn msg_001_create_character_summary_is_present_exactly_on_success() {
    let summary = summary(Sample::Max, 'a');
    let reply =
        |result, summary| ServerMessage::CreateCharacterResult(CreateCharacterResult { result, summary });
    let success = reply(CreateCharacterReason::Ok, Some(summary.clone()));
    let mut with_summary = success.encode(0).unwrap();
    assert_eq!(&with_summary[..2], &[0, 1]);
    assert_eq!(
        ServerMessage::decode(success.id(), &with_summary, 0).unwrap(),
        success
    );
    assert_decode_refuses_field(success.id(), &[0, 0], "summary");
    assert_encode_refuses_field(&reply(CreateCharacterReason::Ok, None), "summary");
    for (code, result) in [
        (1, CreateCharacterReason::NameTaken),
        (2, CreateCharacterReason::NameInvalid),
        (3, CreateCharacterReason::SlotUsed),
        (4, CreateCharacterReason::NotAllowed),
    ] {
        let failure = reply(result, None);
        assert_eq!(failure.encode(0).unwrap(), [code, 0]);
        assert_eq!(
            ServerMessage::decode(failure.id(), &[code, 0], 0).unwrap(),
            failure
        );
        with_summary[0] = code;
        assert_decode_refuses_field(failure.id(), &with_summary, "summary");
        assert_encode_refuses_field(&reply(result, Some(summary.clone())), "summary");
    }
    assert_eq!(
        ServerMessage::decode(success.id(), &[5, 0], 0)
            .unwrap_err()
            .reason,
        WireError::UnknownEnum {
            name: "CreateCharacterReason",
            value: 5
        },
    );
}

/// MSG-001, NQS-022, FXR-098 (Q-1718): `EventEffect` is 0x0312, server to client, reliable, in the world
/// states (`in_world`, `entering`, `zone_loading`) and refused in every other state; its body is the
/// entity's `EntityId` (u32 LE) then the event name as a `string<64>` (u16 LE length, then the bytes). The
/// named fuzz seed decodes to it and re-encodes byte for byte; a cut body, a trailing byte and a 65-byte
/// name fail.
#[test]
fn q_1718_event_effect_wire_shape_states_seed_and_bounds() {
    use SessionState::*;
    let message = ServerMessage::EventEffect(EventEffect {
        id: 7,
        event: "procession".to_owned(),
    });
    assert_eq!(message.id(), 0x0312);
    let body = message.encode(0).unwrap();
    assert_eq!(body, [&[7, 0, 0, 0, 10, 0][..], b"procession"].concat());
    assert_eq!(message.max_body_len(), 4 + 2 + 64);
    let info = server_message_info(0x0312).unwrap();
    assert_eq!(info.name, "EventEffect");
    assert!(info.reliable);
    assert_eq!(info.states, &[InWorld, Entering, ZoneLoading]);
    assert!(client_message_info(0x0312).is_none());

    let seed = include_bytes!("../fuzz/corpus/message_decode/q1718_0312_event_effect");
    let [id_lo, id_hi, 0, 0, seed_body @ ..] = seed.as_slice() else {
        panic!("invalid seed header");
    };
    assert_eq!(u16::from_le_bytes([*id_lo, *id_hi]), 0x0312);
    assert_eq!(seed_body, body.as_slice());
    assert_eq!(ServerMessage::decode(0x0312, seed_body, 0).unwrap(), message);

    for end in 0..body.len() {
        assert!(ServerMessage::decode(0x0312, &body[..end], 0).is_err());
    }
    let mut oversized = body;
    oversized.push(0);
    assert!(matches!(
        ServerMessage::decode(0x0312, &oversized, 0).unwrap_err().reason,
        WireError::TrailingBytes { .. }
    ));
    let longest = ServerMessage::EventEffect(EventEffect {
        id: 7,
        event: "e".repeat(64),
    });
    assert_eq!(
        ServerMessage::decode(0x0312, &longest.encode(0).unwrap(), 0).unwrap(),
        longest
    );
    let too_long = ServerMessage::EventEffect(EventEffect {
        id: 7,
        event: "e".repeat(65),
    });
    assert!(too_long.encode(0).is_err());
    let mut wire = vec![7, 0, 0, 0, 65, 0];
    wire.extend(b"e".repeat(65));
    assert!(ServerMessage::decode(0x0312, &wire, 0).is_err());
}

/// SES-011 (Q-2066): `CharacterList` ends with `last_winner`, one `u8` byte after the slots: the nation
/// that won the realm's most recently finished war, or 0. The whole range 0 – 255 round-trips, and a body
/// without it, or with a byte past it, is refused.
#[test]
fn ses_011_q_2066_character_list_carries_last_winner_after_slots() {
    let decode = |body: &[u8]| ServerMessage::decode(0x0202, body, 0);
    for (slots, last_winner, seed) in [
        (
            2,
            0_u8,
            &include_bytes!("../fuzz/corpus/message_decode/q2066_0202_character_list_last_winner_none")[..],
        ),
        (
            1,
            u8::MAX,
            &include_bytes!("../fuzz/corpus/message_decode/q2066_0202_character_list_last_winner_max")[..],
        ),
    ] {
        let list = ServerMessage::CharacterList(CharacterList {
            slots: vec![None; slots],
            last_winner,
        });
        let body = list.encode(0).unwrap();
        assert!(body.len() <= list.max_body_len());
        // A u16 count, one absent tag per empty slot, then the winner.
        let expected = [&(slots as u16).to_le_bytes()[..], &vec![0; slots], &[last_winner]].concat();
        assert_eq!(body, expected);
        assert_eq!(decode(&body).unwrap(), list);
        assert!(decode(&body[..body.len() - 1]).is_err());
        assert!(decode(&[&body[..], &[0]].concat()).is_err());
        assert_eq!(seed[..4], [0x02, 0x02, 0, 0]);
        assert_eq!(seed[4..], body[..]);
    }
}
