//! Profile entries and engine table schemas shared by runtime and packaging tools.

use crate::{DeclareError, EngineTables, ProfileSchema, RegisterError};

pub mod animation;
pub mod audio;
pub mod c6;
pub mod c6_client;
pub mod collision;
pub mod companion_profile;
pub mod companion_tables;
pub mod controls;
pub mod cursors;
pub mod effects;
pub mod entities;
pub mod environment;
pub mod familiar_profile;
pub mod fonts;
pub mod front;
pub mod helper;
pub mod helper_server;
pub mod hud;
pub mod item_server;
pub mod items;
pub mod items_ui;
pub mod looks;
pub mod merchant_profile;
pub mod merchant_tables;
pub mod npcs;
mod profile_fields;
pub mod render;
pub mod required_strings;
pub mod room_events;
pub mod server;
pub mod settings;
pub mod skill_server;
pub mod skills_ui;
pub mod sky;
pub mod string_catalogues;
pub mod terrain;
pub mod terrain_render;
pub mod ui;
pub mod ui_bindings;
pub mod window;
pub mod zone;

/// Builds the complete engine profile schema (ARCH-040).
pub fn profile_schema() -> Result<ProfileSchema, RegisterError> {
    ProfileSchema::from_registrars(&[
        looks::register_profile,
        animation::register_profile,
        audio::register_profile,
        c6::register_profile,
        companion_profile::register_profile,
        familiar_profile::register_profile,
        c6_client::register_profile,
        collision::register_profile,
        controls::register_profile,
        effects::register_profile,
        entities::register_profile,
        environment::register_profile,
        fonts::register_profile,
        front::register_profile,
        helper_server::register_profile,
        hud::register_profile,
        items::register_profile,
        items_ui::register_profile,
        merchant_profile::register_profile,
        render::register_settings,
        render::register_shading,
        render::register_mesh,
        room_events::register_profile,
        server::register_profile,
        settings::register_profile,
        skills_ui::register_profile,
        sky::register_profile,
        terrain::register_profile,
        terrain_render::register_profile,
        ui::register_profile,
        window::register_profile,
        zone::register_profile,
    ])
}

/// Builds the complete engine table registry (TBL-010).
pub fn engine_tables() -> Result<EngineTables, DeclareError> {
    EngineTables::from_registrars(&[
        looks::register_tables,
        audio::register_tables,
        c6::register_tables,
        c6_client::register_tables,
        effects::register_tables,
        fonts::register_tables,
        front::register_tables,
        helper::register_tables,
        hud::register_tables,
        controls::register_tables,
        items::register_tables,
        npcs::register_tables,
        merchant_tables::register_tables,
        server::register_tables,
        zone::register_tables,
    ])
}
