//! Return to town and its client-side refusals (HLP-080, HLP-081).

use cs_profile::{Profile, ProfileValue};

use super::super::field;
use crate::session::helper::TownCode;

pub(crate) fn listed(profile: &Profile, key: &str, value: i64) -> bool {
    profile
        .list(key)
        .is_some_and(|list| list.contains(&ProfileValue::Int(value)))
}

pub(crate) fn row_int(row: &ProfileValue, key: &str) -> Option<i64> {
    match field(row, key)? {
        ProfileValue::Int(value) => Some(*value),
        _ => None,
    }
}

pub(crate) fn refusal(profile: &Profile, zone: u16, hp: u32, max: u32) -> Option<&'static str> {
    if listed(profile, "hlp.town.refuse_zones", zone.into()) {
        return Some("town.refused");
    }
    let minimum = profile.int("hlp.town.min_hp_percent").unwrap_or(0) as u64;
    let enough = u64::from(hp) * 100 >= u64::from(max) * minimum;
    (!enough && !listed(profile, "hlp.town.hp_exempt_zones", zone.into())).then_some("town.low_hp")
}

pub(crate) fn result(code: TownCode) -> Option<&'static str> {
    Some(match code {
        TownCode::Ok => return None,
        TownCode::Dead => "town.result.dead",
        TownCode::NotAllowed => "town.result.not_allowed",
        TownCode::Busy => "town.result.busy",
        TownCode::Cooldown => "town.result.cooldown",
        TownCode::Stunned => "town.result.stunned",
        TownCode::Zone => "town.result.zone",
        TownCode::Hp => "town.result.hp",
        TownCode::NoPoint => "town.result.no_point",
        TownCode::Other => "town.result.other",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_hlp_09_zone_refusal_precedes_hp_exemption() {
        use cs_profile::{
            MANIFEST_ID, MemorySource,
            engine::{engine_tables, profile_schema},
        };
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='1.11'\n[parts]\nvalues=['helper_ui']",
            )
            .with(
                "profile/ui/helper.toml",
                "[hlp.town]\nrefuse_zones=[1]\nhp_exempt_zones=[1,2]\nmin_hp_percent=50",
            );
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        assert_eq!(refusal(&profile, 1, 99, 100), Some("town.refused"));
        assert_eq!(refusal(&profile, 2, 1, 100), None);
        assert_eq!(refusal(&profile, 3, u32::MAX / 2 + 1, u32::MAX), None);
        assert_eq!(refusal(&profile, 3, u32::MAX / 2, u32::MAX), Some("town.low_hp"));
    }
}
