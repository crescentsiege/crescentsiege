#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../src/gm/line.rs"]
mod line;

#[path = "../../src/gm/ruler_line.rs"]
mod ruler_line;

#[path = "../../src/gm/war_line.rs"]
mod war_line;

use line::{Command, Social};

fuzz_target!(|input: &[u8]| {
    if let Ok(text) = std::str::from_utf8(input) {
        for gm_level in 0..=3 {
            if let Some(Ok(command)) = ruler_line::parse(text, gm_level) {
                assert_eq!(gm_level, 3);
                assert_ne!(command.nation, 0);
                for lower in 0..gm_level {
                    assert_eq!(ruler_line::parse(text, lower), None);
                }
            }
            if let Some(Ok(command)) = war_line::parse(text, gm_level) {
                use war_line::Command as War;
                let minimum = match command {
                    War::List => 1,
                    War::Waves(_) | War::Counts(_) => 2,
                    _ => 3,
                };
                assert!(gm_level >= minimum);
                for lower in 0..minimum {
                    assert_eq!(war_line::parse(text, lower), None);
                }
            }
            if let Ok(command) = line::parse(text, gm_level) {
                let minimum = match command {
                    Command::Social(Social::Info(_) | Social::Show(..)) => 1,
                    Command::Social(Social::Add(..) | Social::Disband(_) | Social::Restore(_) | Social::Send(..)) => 3,
                    Command::Social(_) => 2,
                    Command::Help
                    | Command::Stalls
                    | Command::Where(_)
                    | Command::MallPoints(None, _)
                    | Command::Inventory(_)
                    | Command::Quests(_)
                    | Command::Party(_) => 1,
                    Command::Shutdown(_)
                    | Command::MallPoints(Some(_), _)
                    | Command::MallGive(..)
                    | Command::Drop(_)
                    | Command::Class(..)
                    | Command::Cast(..)
                    | Command::SealedRestore(..)
                    | Command::Schedule(_)
                    | Command::CastleOwner(..) => 3,
                    Command::GotoName(_)
                    | Command::GotoPoint { .. }
                    | Command::Summon(_)
                    | Command::Zone(_)
                    | Command::Spawn(..)
                    | Command::Kill(_)
                    | Command::Heal(_)
                    | Command::Level(..)
                    | Command::SkillPoints(..)
                    | Command::SkillReset(..)
                    | Command::Experience(..)
                    | Command::StatPoints(..)
                    | Command::StatReset(_)
                    | Command::Status(..)
                    | Command::Unstatus(..)
                    | Command::Cooldowns(..)
                    | Command::Speed(_)
                    | Command::Time(_)
                    | Command::Weather(..)
                    | Command::Notice(_)
                    | Command::Kick(_)
                    | Command::Mute(..)
                    | Command::Invisible(_)
                    | Command::Equip(..)
                    | Command::Give(..)
                    | Command::Take(..)
                    | Command::Money(..)
                    | Command::Durability(..)
                    | Command::State(..)
                    | Command::DropTest(..)
                    | Command::ItemLog(..)
                    | Command::Showcase(..)
                    | Command::FortuneReset(_)
                    | Command::SealedList
                    | Command::Clock(_)
                    | Command::Bind(..)
                    | Command::Var(..)
                    | Command::WorldVar(..)
                    | Command::Event(..)
                    | Command::EventMarks(_)
                    | Command::Release(_)
                    | Command::Quest(..)
                    | Command::QuestCount(..)
                    | Command::PartyKick(_)
                    | Command::PartyDisband(_)
                    | Command::StallClose(_)
                    | Command::FamiliarLevel(..)
                    | Command::FamiliarFeed(..)
                    | Command::CompanionDismiss(_) => 2,
                    Command::Familiar(_) => 1,
                    Command::FamiliarMake(..) => 3,
                };
                assert!(gm_level >= minimum);
                for lower in 0..minimum {
                    assert_eq!(line::parse(text, lower), Err("unknown command"));
                }
            }
        }
    }
});
