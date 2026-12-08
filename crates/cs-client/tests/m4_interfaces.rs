// T-GST-01 front-end driving interface compile check.
#[test]
fn t_gst_01_client_modules_compile() {
    #[allow(unused_imports)]
    use cs_client::{
        capture,
        front::{
            Screen, ScreenAction, SessionPort, roles,
            screens::{create, handover, loading, login, nation, rename, select, splash, world, world_list},
            stub,
        },
        input::{bindings, keys, routing},
        settings::{files, flags, rebind, store, window},
    };

    #[cfg(feature = "dev")]
    let _ = cs_client::ui_test::run;
    let _: Option<&dyn SessionPort> = None;
    let _: (Screen, ScreenAction) = (Screen::Splash, ScreenAction::SplashSkip);
}
