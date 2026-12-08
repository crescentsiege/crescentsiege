use cs_profile::engine::{self, controls, fonts, front, settings, ui};
use cs_profile::{Registrar, TableRegistrar, settings_schema};

// T-GST-02, T-INP-03 and T-SET-05 compile check for the shared M4 registrars.
#[test]
fn t_gst_02_front_registrars_compile() {
    let _: [Registrar; 6] = [
        controls::register_profile,
        fonts::register_profile,
        front::register_profile,
        settings::register_profile,
        settings_schema::register_profile,
        ui::register_profile,
    ];
    let _: TableRegistrar = front::register_tables;
    engine::profile_schema().unwrap();
    engine::engine_tables().unwrap();
}
