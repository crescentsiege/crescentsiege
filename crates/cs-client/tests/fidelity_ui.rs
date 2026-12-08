//! T-REF-01 and T-GST-16 developer capture acceptance.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::expect_used)]

#[cfg(not(feature = "dev"))]
#[test]
fn t_ref_01_t_gst_16_requires_developer_build() {
    println!("SKIPPED UI fidelity: requires --features dev");
}

#[cfg(feature = "dev")]
mod dev {
    use std::{
        fs,
        path::{Path, PathBuf},
        process::{Command, Output},
    };

    use cs_client::capture;
    use cs_engine::capture::images;
    use cs_render::RgbaImage;
    use cs_testdata::front::captures as fixture;
    use serde_json::Value;

    #[test]
    fn t_ref_01_synthetic_screenshot_and_uneven_sequence() {
        let root = tempfile::tempdir().unwrap();
        let content = root.path().join("content");
        let references = root.path().join("reference");
        let report = root.path().join("report");
        fixture::write_content(&content).unwrap();
        let still = references.join("screenshot");
        let sequence = references.join("sequence");
        fs::create_dir_all(&still).unwrap();
        fs::create_dir_all(&sequence).unwrap();
        fs::write(still.join("capture.toml"), fixture::SCREENSHOT).unwrap();
        fs::write(sequence.join("capture.toml"), fixture::SEQUENCE).unwrap();

        png(&still, "splash.png", [32, 24], fixture::LOGO);
        for (file, color) in [
            ("solid.png", fixture::LOGO),
            ("dark.png", fixture::BLACK),
            ("half.png", [128, 0, 0, 191]),
            ("ignored.png", fixture::LOGIN),
            ("login.png", fixture::LOGIN),
            ("anchored.png", fixture::LOGIN),
        ] {
            png(&sequence, file, [1024, 768], color);
        }

        let output = command("--run-captures", &references, &content, &report);
        assert!(output.status.success(), "{}", describe(&output));
        let result = load_report(&report);
        assert_eq!(result["passed"].as_u64(), Some(2), "{result:#}");
        let still_report = &result["captures"][0]["frames"][0];
        exact(still_report);
        let frames = result["captures"][1]["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 6);
        exact(&frames[0]);
        exact(&frames[1]);
        exact(&frames[2]);
        assert_eq!(frames[3]["status"], "not_compared");
        for frame in &frames[4..] {
            exact(frame);
            assert_eq!(frame["screen"], "login");
            assert_eq!(frame["variation_masks"], serde_json::json!([[16, 0, 4, 4]]));
        }

        let rendered = root.path().join("rendered");
        let output = command("--capture", &still.join("capture.toml"), &content, &rendered);
        assert!(output.status.success(), "{}", describe(&output));
        let (image, _) = images::read_png(&rendered.join("image.png")).unwrap();
        assert_eq!(image.rgba, fixture::pixels(32, 24, fixture::LOGO));

        png(&still, "splash.png", [32, 24], fixture::LOGIN);
        let output = command("--run-captures", &references, &content, &report);
        assert!(!output.status.success(), "{}", describe(&output));
        let result = load_report(&report);
        assert_eq!(result["failed"].as_u64(), Some(1), "{result:#}");
        let path = PathBuf::from(result["captures"][0]["frames"][0]["artifacts"].as_str().unwrap());
        for file in ["actual.png", "expected.png", "difference.png"] {
            assert!(path.join(file).is_file());
        }
    }

    #[test]
    fn t_ref_01_tst_012_capture_face_is_scoped_and_resolved_in_order() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile-content");
        let substitute = root.path().join("substitute-content");
        let repo = root.path().join("reference");
        let ui = repo.join("ui");
        let report = root.path().join("report");
        fixture::write_text_content(&profile, false).unwrap();
        fixture::write_text_content(&substitute, true).unwrap();
        fixture::write_capture_fonts(&repo).unwrap();
        let manifest = recording(&ui, "inherited", fixture::TEXT_SCREENSHOT);

        let stock = root.path().join("rendered-profile");
        let replacement = root.path().join("rendered-substitute");
        for (content, out) in [(&profile, &stock), (&substitute, &replacement)] {
            let output = command("--capture", &manifest, content, out);
            assert!(output.status.success(), "{}", describe(&output));
        }
        let oracle = |out: &Path| out.join("image.png");
        assert_ne!(
            images::read_png(&oracle(&stock)).unwrap().0.rgba,
            images::read_png(&oracle(&replacement)).unwrap().0.rgba,
            "the synthetic faces must draw different pixels",
        );
        let stock_manifest = format!("text_face = 'stock'\n{}", fixture::TEXT_SCREENSHOT);
        let override_manifest = format!(
            "{}{}",
            fixture::TEXT_SCREENSHOT,
            fixture::FONT_MANIFEST.replace("Regular.ttf", "Bold.ttf")
        );
        let missing_manifest = format!(
            "{}{}",
            fixture::TEXT_SCREENSHOT,
            fixture::FONT_MANIFEST.replace("Regular.ttf", "missing.ttf")
        );
        recording(&ui, "stock", &stock_manifest);
        recording(&ui, "override", &override_manifest);
        recording(&ui, "missing", &missing_manifest);
        for (name, out) in [
            ("inherited", &replacement),
            ("override", &stock),
            ("stock", &stock),
        ] {
            fs::copy(oracle(out), ui.join(name).join("image.png")).unwrap();
        }
        let output = command("--run-captures", &ui, &profile, &report);
        let result = load_report(&report);
        assert!(output.status.success(), "{}\n{result:#}", describe(&output));
        assert_eq!(result["passed"], 3, "{result:#}");
        assert_eq!(result["skipped"], 1, "{result:#}");
        let captures = result["captures"].as_array().unwrap();
        for index in [0, 2, 3] {
            exact(&captures[index]["frames"][0]);
        }
        assert_eq!(captures[1]["reason"], "capture font missing");
        assert_eq!(
            captures[0]["frames"][0]["comparison"]["text"][0]["reason"],
            "text in a substitute font (STR-020, REF-003)"
        );

        fs::remove_file(repo.join("fonts/fonts.toml")).unwrap();
        fs::copy(oracle(&stock), ui.join("inherited/image.png")).unwrap();
        let output = command("--run-captures", &ui, &profile, &report);
        assert!(output.status.success(), "{}", describe(&output));
        exact(&load_report(&report)["captures"][0]["frames"][0]);
    }

    #[test]
    fn t_ref_01_tst_012_raster_uses_the_resolved_capture_face() {
        let root = tempfile::tempdir().unwrap();
        let content = root.path().join("content");
        let blank_content = root.path().join("blank-content");
        let references = root.path().join("references");
        let report = root.path().join("report");
        fixture::write_text_content(&content, true).unwrap();
        fixture::write_text_content(&blank_content, false).unwrap();
        fixture::write_capture_fonts(&references).unwrap();

        let raster = "[text_face.raster]\nhinting = 'none'\npen = 'whole'\nlevels = 2\ntable = [0, 0]\n";
        let manifest = references.join("fonts/fonts.toml");
        fs::write(manifest, format!("{}{raster}", fixture::FONT_MANIFEST)).unwrap();
        let local_face = format!("{}{}", fixture::TEXT_SCREENSHOT, fixture::FONT_MANIFEST);
        let inherited = recording(&references, "inherited", fixture::TEXT_SCREENSHOT);
        let local = recording(&references, "local", &local_face);
        let explicit = recording(&references, "explicit", &format!("{local_face}{raster}"));

        let blank = root.path().join("blank");
        let visible = root.path().join("visible");
        for (content, out) in [(&blank_content, &blank), (&content, &visible)] {
            let output = command("--capture", &explicit, content, out);
            assert!(output.status.success(), "{}", describe(&output));
        }
        assert_ne!(
            images::read_png(&blank.join("image.png")).unwrap().0.rgba,
            images::read_png(&visible.join("image.png")).unwrap().0.rgba,
        );
        for (manifest, out) in [(&inherited, &blank), (&local, &visible), (&explicit, &blank)] {
            fs::copy(out.join("image.png"), manifest.with_file_name("image.png")).unwrap();
        }
        let output = command("--run-captures", &references, &content, &report);
        let result = load_report(&report);
        assert!(output.status.success(), "{}\n{result:#}", describe(&output));
        assert_eq!(result["passed"], 3, "{result:#}");
        for capture in result["captures"].as_array().unwrap() {
            exact(&capture["frames"][0]);
        }
    }

    #[test]
    fn t_ref_01_tst_013_ui_background_bounds_and_opaque_artifacts() {
        let root = tempfile::tempdir().unwrap();
        let content = root.path().join("content");
        let references = root.path().join("reference");
        let report = root.path().join("report");
        fixture::write_content(&content).unwrap();
        let half = fixture::SCREENSHOT.replace("opacity = 1.0", "opacity = 0.5");
        let opaque = format!("{half}\n[[opaque]]\nrect = [0, 0, 16, 12]\nreason = 'body'");
        recording(&references, "interval", &half);
        recording(&references, "opaque", &opaque);
        let empty = fixture::SCREENSHOT.replace("opacity = 1.0", "opacity = 0.0")
            + "\n[[mask]]\nrect = [0, 0, 16, 12]\nreason = 'test mask'\n";
        recording(&references, "world-only", &empty);
        for name in ["interval", "opaque", "world-only"] {
            png(&references.join(name), "image.png", [32, 24], [220, 60, 40, 191]);
        }

        let output = command("--run-captures", &references, &content, &report);
        assert!(!output.status.success(), "{}", describe(&output));
        let result = load_report(&report);
        assert_eq!(result["passed"], 1, "{result:#}");
        assert_eq!(result["failed"], 2, "{result:#}");
        let entries = result["captures"].as_array().unwrap();
        let interval = &entries[0]["frames"][0];
        exact(interval);
        assert_eq!(
            interval["comparison"]["world_mask"]["reason"],
            "world behind the UI"
        );
        assert_eq!(interval["comparison"]["world_mask"]["pixels"], 576);
        let opaque = &entries[1]["frames"][0];
        assert_eq!(opaque["status"], "failed");
        let dir = PathBuf::from(opaque["artifacts"].as_str().unwrap());
        for (file, first_pixel) in [
            ("expected.png", [220, 60, 40, 191]),
            ("actual.png", [128, 0, 0, 191]),
            ("difference.png", [92, 60, 40, 255]),
            ("ui-black.png", [128, 0, 0, 191]),
            ("ui-white.png", [255, 127, 127, 191]),
        ] {
            assert_eq!(
                images::read_png(&dir.join(file)).unwrap().0.rgba[..4],
                first_pixel
            );
        }
        assert_eq!(entries[2]["reason"], "no frame was compared");
        let world_only = &entries[2]["frames"][0];
        assert_eq!(world_only["status"], "not_compared");
        assert_eq!(world_only["reason"], "no compared area");
        assert_eq!(world_only["comparison"]["world_mask"]["pixels"], 576);
    }

    #[test]
    fn t_ref_01_ref_021_future_captures_and_frames_skip_before_replay() {
        let root = tempfile::tempdir().unwrap();
        let content = root.path().join("content");
        let references = root.path().join("reference");
        let report = root.path().join("report");
        fixture::write_content(&content).unwrap();
        recording(
            &references,
            "all-future",
            &fixture::MILESTONE_SEQUENCE.replace("M6", "M13").replace(
                "file = \"splash.png\"",
                "file = \"splash.png\"\nmilestone = \"M13\"",
            ),
        );
        recording(
            &references,
            "capture-future",
            "kind = 'screenshot'\nmilestone = 'M13'\nviewport = { width = 32, height = 24 }",
        );
        recording(
            &references,
            "hud/default",
            "kind = 'screenshot'\nviewport = { width = 32, height = 24 }",
        );
        recording(
            &references,
            "mixed",
            &fixture::MILESTONE_SEQUENCE.replace("M6", "M13"),
        );
        png(&references.join("mixed"), "splash.png", [32, 24], fixture::LOGO);
        let output = command("--run-captures", &references, &content, &report);
        assert!(output.status.success(), "{}", describe(&output));
        let result = load_report(&report);
        assert_eq!(result["passed"], 1, "{result:#}");
        assert_eq!(result["failed"], 0, "{result:#}");
        assert_eq!(result["skipped"], 3, "{result:#}");
        let entries = result["captures"].as_array().unwrap();
        assert_eq!(
            entries[0]["reason"],
            "prerequisite missing: no frame was compared"
        );
        for (capture, reason) in [(&entries[1], "M13"), (&entries[2], "no setup")] {
            assert_eq!(capture["status"], "skipped");
            assert_eq!(capture["reason"], reason);
            assert!(capture["frames"].as_array().unwrap().is_empty());
        }
        let mixed = entries[3]["frames"].as_array().unwrap();
        exact(&mixed[0]);
        for (frame, reason) in [(&mixed[1], "M13"), (&mixed[2], "state not supported")] {
            assert_eq!(frame["status"], "not_compared");
            assert_eq!(frame["reason"], reason);
            assert!(frame["comparison"].is_null());
            assert!(frame["tick"].is_null());
        }
    }

    #[test]
    fn t_gst_16_large_viewport_replays_named_action_and_reports_placement() {
        let root = tempfile::tempdir().unwrap();
        let content = root.path().join("content");
        let references = root.path().join("reference");
        let report = root.path().join("report");
        fixture::write_content(&content).unwrap();
        fs::create_dir_all(&references).unwrap();
        fs::write(references.join("capture.toml"), fixture::PLACEMENT).unwrap();

        let output = command("--run-captures", &references, &content, &report);
        assert!(output.status.success(), "{}", describe(&output));
        let result = load_report(&report);
        let entry = &result["captures"][0];
        assert_eq!(entry["status"], "skipped");
        let frame = &entry["frames"][0];
        assert_eq!(frame["status"], "not_compared");
        assert_eq!(frame["screen"], "login");
        assert_eq!(frame["windows"]["login"], serde_json::json!([0, 0, 32, 24]));
    }

    #[test]
    fn t_gst_16_loads_reference_front_manifests() {
        let Some(references) = std::env::var_os("CS_REFERENCE_DIR") else {
            println!("SKIPPED reference UI manifest validation: CS_REFERENCE_DIR is unset");
            return;
        };
        let directory = Path::new(&references).join("ui");
        let mut loaded = 0;
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path().join("capture.toml");
            if path.is_file()
                && capture::validate_manifest(&path)
                    .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
            {
                loaded += 1;
            }
        }
        assert!(loaded > 0, "no reference front manifests found");
        println!("Validated {loaded} reference front manifests");
    }

    #[test]
    fn t_gst_16_reference_comparison() {
        let (Some(reference), Some(store)) = (
            std::env::var_os("CS_REFERENCE_DIR"),
            std::env::var_os("CS_CAPTURE_STORE"),
        ) else {
            println!("SKIPPED reference UI fidelity: CS_REFERENCE_DIR and CS_CAPTURE_STORE are required");
            return;
        };
        let report = tempfile::tempdir().unwrap();
        let reference = Path::new(&reference).join("ui");
        let output = command("--run-captures", &reference, Path::new(&store), report.path());
        println!("{}", describe(&output));
        assert!(output.status.success());
    }

    fn exact(frame: &Value) {
        assert_eq!(frame["status"], "passed", "{frame:#}");
        for value in frame["comparison"]["metrics"]["mean_absolute_difference"]
            .as_array()
            .unwrap()
        {
            assert_eq!(value.as_f64(), Some(0.0), "{frame:#}");
        }
    }

    fn recording(root: &Path, name: &str, manifest: &str) -> PathBuf {
        let folder = root.join(name);
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("capture.toml");
        fs::write(&file, manifest).unwrap();
        file
    }

    fn png(dir: &Path, file: &str, [width, height]: [u32; 2], colour: [u8; 4]) {
        let rgba = fixture::pixels(width, height, colour);
        images::write_png(&dir.join(file), &RgbaImage { width, height, rgba }).unwrap();
    }

    fn load_report(report: &Path) -> Value {
        serde_json::from_slice(&fs::read(report.join("report.json")).unwrap()).unwrap()
    }

    fn command(mode: &str, path: &Path, content: &Path, report: &Path) -> Output {
        Command::new(env!("CARGO_BIN_EXE_cs-client"))
            .args(["--dev", mode])
            .arg(path)
            .arg("--content")
            .arg(content)
            .arg("--report")
            .arg(report)
            .output()
            .unwrap()
    }

    fn describe(output: &Output) -> String {
        format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    }
}
