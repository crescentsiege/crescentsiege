use cs_formats::texture::sequence::{
    Error, LoopMode, MAX_FRAMES, MAX_SEQUENCE_BYTES, frame_at, parse, validate,
};

fn descriptor(mode: &str) -> String {
    format!(
        "frames = [\"water/a.ktx2\", \"water/b.ktx2\", \"water/c.ktx2\"]\nframe_rate = 2\nloop_mode = \"{mode}\"\n"
    )
}

#[test]
fn t_tex_04_frames_change_at_half_second_intervals() {
    for (mode, parsed, frames) in [
        ("loop", LoopMode::Loop, [0, 1, 2, 0, 1, 2, 0, 1, 2]),
        ("once", LoopMode::Once, [0, 1, 2, 2, 2, 2, 2, 2, 2]),
        ("ping-pong", LoopMode::PingPong, [0, 1, 2, 1, 0, 1, 2, 1, 0]),
    ] {
        let source = descriptor(mode);
        validate(source.as_bytes()).unwrap();
        let seq = parse(source.as_bytes()).unwrap();
        assert_eq!(seq.frames(), ["water/a.ktx2", "water/b.ktx2", "water/c.ktx2"]);
        assert_eq!(seq.frame_rate(), 2.0);
        assert_eq!(seq.loop_mode(), parsed);
        for (i, frame) in frames.into_iter().enumerate() {
            assert_eq!(frame_at(&seq, i as f64 * 0.5), frame);
            assert_eq!(frame_at(&seq, i as f64 * 0.5 + 0.49999), frame);
        }
        for time in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(frame_at(&seq, time), 0);
        }
        assert!(frame_at(&seq, f64::MAX) < seq.frames().len());
    }
}

#[test]
fn t_tex_04_single_frame_and_fractional_rate() {
    let seq = parse(b"frames=['a']\nframe_rate=0.5\nloop_mode='ping-pong'").unwrap();
    assert_eq!(frame_at(&seq, 10.0), 0);
    let seq = parse(b"frames=['a', 'b']\nframe_rate=0.5\nloop_mode='ping-pong'").unwrap();
    assert_eq!([1.99, 2.0, 3.99, 4.0].map(|t| frame_at(&seq, t)), [0, 1, 1, 0]);
}

#[test]
fn t_tex_04_strict_descriptor_validation() {
    let base = descriptor("loop");
    for extra in ["unknown = 1", "frame_rate = 3", "[extension]\nvalue = 1"] {
        let source = format!("{base}{extra}");
        assert!(matches!(parse(source.as_bytes()), Err(Error::Toml(_))));
    }
    for rate in ["0", "-1", "nan", "inf", "-inf"] {
        let source = base.replace("= 2", &format!("= {rate}"));
        assert!(matches!(parse(source.as_bytes()), Err(Error::Rate)));
    }
    for id in [
        "",
        "A",
        "a/../b",
        "a//b",
        "é",
        "/a",
        "a/",
        "a/./b",
        &"a".repeat(256),
    ] {
        let source = base.replace("water/a.ktx2", id);
        assert!(
            matches!(parse(source.as_bytes()), Err(Error::AssetId(0))),
            "{id:?}"
        );
    }
    for source in [
        "",
        "frames = ['a']\nframe_rate = 2",
        &descriptor("ping_pong"),
        &base.replace("= 2", "= '2'"),
    ] {
        assert!(matches!(parse(source.as_bytes()), Err(Error::Toml(_))));
    }
    let empty = "frames=[]\nframe_rate=1\nloop_mode='once'";
    assert!(matches!(parse(empty.as_bytes()), Err(Error::FrameCount)));
    let many = format!(
        "frames=[{}'a']\nframe_rate=1\nloop_mode='once'",
        "'a',".repeat(MAX_FRAMES)
    );
    assert!(matches!(parse(many.as_bytes()), Err(Error::FrameCount)));
    assert!(matches!(parse(&[0xff]), Err(Error::Utf8(_))));
    assert!(matches!(
        parse(&vec![b' '; MAX_SEQUENCE_BYTES + 1]),
        Err(Error::TooLarge)
    ));
}
