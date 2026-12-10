use std::io::Write;

use cs_proto::*;

#[test]
fn t_net_02_frame_limits_without_oversize_allocations() {
    let limits = FrameLimits::default();
    for (direction, logged_in, expected) in [
        (Direction::ClientToServer, false, DEFAULT_PRE_LOGIN_FRAME_LIMIT),
        (Direction::ServerToClient, false, DEFAULT_PRE_LOGIN_FRAME_LIMIT),
        (Direction::ClientToServer, true, DEFAULT_CLIENT_FRAME_LIMIT),
        (Direction::ServerToClient, true, DEFAULT_SERVER_FRAME_LIMIT),
    ] {
        let limit = limits.limit(direction, logged_in);
        assert_eq!(limit, expected);
        let writer = FrameWriter::new(direction, limit).with_compression_threshold(usize::MAX);
        let body = vec![42; limit as usize - 3];
        let wire = writer.write(0x0107, &body).unwrap();
        assert_eq!(wire.len(), limit as usize + 4);
        let frame = FrameReader::new(direction, limit)
            .read(&mut wire.as_slice())
            .unwrap()
            .unwrap();
        assert_eq!(frame, Frame { id: 0x0107, body });

        for size in [limit + 1, u32::MAX] {
            let declared = size.to_le_bytes();
            let mut reader = FrameReader::new(direction, limit);
            let stats = allocation_counter::measure(|| {
                assert_eq!(reader.read(&mut &declared[..3]).unwrap(), None);
                assert_eq!(
                    reader.read(&mut &declared[3..]).unwrap_err(),
                    FrameError::FrameTooLarge {
                        size: size as usize,
                        limit
                    }
                );
            });
            assert_eq!(stats.count_total, 0);
            assert_eq!(reader.read(&mut &[][..]).unwrap_err(), FrameError::ReaderFailed);
        }
        assert_eq!(
            writer.write(0x0107, &vec![42; limit as usize - 2]).unwrap_err(),
            FrameError::FrameTooLarge {
                size: limit as usize + 1,
                limit
            },
        );
    }
}

#[test]
fn t_net_02_body_bounds_and_trailing_data_without_allocations() {
    let mut late_invalid_utf8 = vec![32, 0];
    late_invalid_utf8.extend_from_slice(&[b'a'; 32]);
    late_invalid_utf8.extend_from_slice(&[1, 0, 0xff]);

    let mut late_truncated_list = vec![1, 0, b'a', 2, 0, 1, 0, b'b', 10, 0];
    late_truncated_list.extend_from_slice(b"xyz");
    let mut invalid_rulers = vec![0, 0, 1, 1, 2]; // zero worlds, present option, 513 rulers
    invalid_rulers.extend_from_slice(&[0; 64]);

    for (id, body, server_to_client, expected) in [
        (
            0x0101,
            &b"\xff\xff"[..],
            false,
            WireError::Bound {
                actual: 65535,
                max: 32,
            },
        ),
        (
            0x0101,
            &b"\x20\x00"[..],
            false,
            WireError::Truncated {
                needed: 32,
                remaining: 0,
            },
        ),
        (0x0101, &late_invalid_utf8, false, WireError::InvalidUtf8),
        (
            0x0106,
            &b"\0"[..],
            false,
            WireError::TrailingBytes { remaining: 1 },
        ),
        (
            0x0101,
            &b"\x01\0a\x01\0b\0"[..],
            false,
            WireError::TrailingBytes { remaining: 1 },
        ),
        (
            0x0107,
            &b"\x41\x00"[..],
            true,
            WireError::Bound { actual: 65, max: 64 },
        ),
        (
            0x0107,
            &b"\x40\x00"[..],
            true,
            WireError::Truncated {
                needed: 448,
                remaining: 0,
            },
        ),
        (0x0107, &b"\0\0\x02"[..], true, WireError::InvalidOption(2)),
        (
            0x0107,
            &invalid_rulers,
            true,
            WireError::Bound {
                actual: 513,
                max: 512,
            },
        ),
        (
            0x0109,
            &b"\xff\xff"[..],
            true,
            WireError::Bound {
                actual: 65535,
                max: 32,
            },
        ),
        (
            0x0109,
            &b"\x20\x00"[..],
            true,
            WireError::Truncated {
                needed: 32,
                remaining: 0,
            },
        ),
        (
            0x0007,
            &b"\0\0\x09\0"[..],
            true,
            WireError::Bound { actual: 9, max: 8 },
        ),
        (
            0x0007,
            &late_truncated_list,
            true,
            WireError::Truncated {
                needed: 10,
                remaining: 3,
            },
        ),
        (
            0x0007,
            &b"\0\0\0\0\x03"[..],
            true,
            WireError::UnknownEnum {
                name: "SystemMessageStyle",
                value: 3,
            },
        ),
    ] {
        let stats = allocation_counter::measure(|| {
            let error = if server_to_client {
                ServerMessage::decode(id, body, 0).unwrap_err()
            } else {
                ClientMessage::decode(id, body, 0).unwrap_err()
            };
            assert_eq!(error, DecodeError { id, reason: expected });
        });
        assert_eq!(stats.count_total, 0, "message {id:#06x}");
    }
}

fn raw_compressed(claim: u32, compressed: &[u8]) -> Vec<u8> {
    let wire_size = 7 + compressed.len() as u32;
    [
        wire_size.to_le_bytes().as_slice(),
        &[1, 2, 0],
        &claim.to_le_bytes(),
        compressed,
    ]
    .concat()
}

#[test]
fn t_net_03_checks_compressed_size_and_exact_output() {
    let limit = DEFAULT_PRE_LOGIN_FRAME_LIMIT;
    let compressed = zstd::bulk::compress(&[9; 1024], 3).unwrap();
    let max_body = limit - (FRAME_HEADER_LEN as u32 - size_of::<u32>() as u32);
    let at_limit = vec![9; max_body as usize];
    let wire = FrameWriter::new(Direction::ServerToClient, limit)
        .write(2, &at_limit)
        .unwrap();
    assert_eq!(
        FrameReader::new(Direction::ServerToClient, limit)
            .read(&mut wire.as_slice())
            .unwrap()
            .unwrap(),
        Frame {
            id: 2,
            body: at_limit
        }
    );
    for claim in [max_body + 1, limit, u32::MAX] {
        let over_limit = raw_compressed(claim, &compressed);
        let mut input = over_limit.as_slice();
        let expected = FrameError::DecompressedTooLarge {
            size: claim as usize,
            limit: max_body,
        };
        let stats = allocation_counter::measure(|| {
            assert_eq!(
                FrameReader::new(Direction::ServerToClient, limit)
                    .read(&mut input)
                    .unwrap_err(),
                expected
            );
            assert_eq!(input, compressed);
        });
        assert_eq!(stats.count_total, 0);
    }
    let too_large = vec![9; max_body as usize + 1];
    let stats = allocation_counter::measure(|| {
        assert_eq!(
            FrameWriter::new(Direction::ServerToClient, limit)
                .write(2, &too_large)
                .unwrap_err(),
            FrameError::DecompressedTooLarge {
                size: too_large.len(),
                limit: max_body
            }
        );
    });
    assert_eq!(stats.count_total, 0);
    for wrong in [0, 1023, 1025] {
        let wire = raw_compressed(wrong, &compressed);
        assert_eq!(
            FrameReader::new(Direction::ServerToClient, limit)
                .read(&mut wire.as_slice())
                .unwrap_err(),
            FrameError::DecompressedSizeMismatch {
                expected: wrong as usize,
                actual: 1024
            }
        );
    }

    // A streaming zstd encoder can omit the zstd frame content-size field. The CS
    // prefix must still match the actual number of bytes written.
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
    encoder.include_contentsize(false).unwrap();
    encoder.write_all(&[9; 1024]).unwrap();
    let streaming = encoder.finish().unwrap();
    assert_eq!(zstd::zstd_safe::get_frame_content_size(&streaming).unwrap(), None);
    let wire = raw_compressed(1025, &streaming);
    assert_eq!(
        FrameReader::new(Direction::ServerToClient, limit)
            .read(&mut wire.as_slice())
            .unwrap_err(),
        FrameError::DecompressedSizeMismatch {
            expected: 1025,
            actual: 1024
        }
    );
    let too_small = raw_compressed(1023, &streaming);
    assert!(
        FrameReader::new(Direction::ServerToClient, limit)
            .read(&mut too_small.as_slice())
            .is_err()
    );
    let concatenated = [compressed.as_slice(), &compressed].concat();
    let wire = raw_compressed(2048, &concatenated);
    assert_eq!(
        FrameReader::new(Direction::ServerToClient, limit)
            .read(&mut wire.as_slice())
            .unwrap_err(),
        FrameError::InvalidCompression
    );
}

#[test]
fn net_010_incremental_frames_and_limit_transition() {
    let direction = Direction::ServerToClient;
    let mut writer = FrameWriter::new(direction, DEFAULT_PRE_LOGIN_FRAME_LIMIT);
    let plain = writer.write(0x1234, &[9; DEFAULT_COMPRESSION_THRESHOLD]).unwrap();
    assert_eq!(&plain[..7], &[3, 4, 0, 0, 0, 0x34, 0x12]);
    writer.set_limit(DEFAULT_SERVER_FRAME_LIMIT);
    let compressed_body = vec![5; DEFAULT_PRE_LOGIN_FRAME_LIMIT as usize + 1];
    let compressed = writer.write(0x0107, &compressed_body).unwrap();
    assert_eq!(&compressed[4..11], &[1, 7, 1, 1, 16, 0, 0]);

    for split in 1..plain.len() {
        let mut reader = FrameReader::new(direction, DEFAULT_PRE_LOGIN_FRAME_LIMIT);
        assert_eq!(reader.read(&mut &plain[..split]).unwrap(), None);
        assert_eq!(
            reader.set_limit(DEFAULT_SERVER_FRAME_LIMIT).unwrap_err(),
            FrameError::FrameInProgress
        );
        let rest = [&plain[split..], &compressed].concat();
        let mut input = rest.as_slice();
        assert_eq!(reader.read(&mut input).unwrap().unwrap().id, 0x1234);
        assert_eq!(input, compressed);
        reader.set_limit(DEFAULT_SERVER_FRAME_LIMIT).unwrap();
        for (i, byte) in input.iter().enumerate() {
            let frame = reader.read(&mut std::slice::from_ref(byte)).unwrap();
            if i == input.len() - 1 {
                assert_eq!(
                    frame.unwrap(),
                    Frame {
                        id: 0x0107,
                        body: compressed_body.clone()
                    }
                );
            } else {
                assert_eq!(frame, None);
            }
        }
    }
    let up = Direction::ClientToServer;
    assert_eq!(
        FrameReader::new(up, DEFAULT_CLIENT_FRAME_LIMIT)
            .read(&mut compressed.as_slice())
            .unwrap_err(),
        FrameError::ClientCompression
    );
    let mut invalid_flags = plain;
    invalid_flags[4] = 2;
    assert_eq!(
        FrameReader::new(direction, DEFAULT_SERVER_FRAME_LIMIT)
            .read(&mut invalid_flags.as_slice())
            .unwrap_err(),
        FrameError::InvalidFlags(2)
    );
    assert_eq!(
        FrameReader::new(direction, DEFAULT_SERVER_FRAME_LIMIT)
            .read(&mut &b"\x02\0\0\0"[..])
            .unwrap_err(),
        FrameError::FrameTooShort(2)
    );
    assert_eq!(
        FrameReader::new(direction, DEFAULT_SERVER_FRAME_LIMIT)
            .read(&mut &b"\x03\0\0\0\x01\0\0"[..])
            .unwrap_err(),
        FrameError::MissingDecompressedSize
    );
}

#[test]
fn net_022_debug_redacts_passwords_and_tickets() {
    let password = "synthetic-password";
    let login = ClientMessage::Login(Login {
        account: "synthetic".into(),
        password: password.into(),
    });
    let create = ClientMessage::CreateAccount(CreateAccount {
        account: "synthetic".into(),
        password: password.into(),
    });
    let ticket = ServerMessage::WorldTicket(WorldTicket {
        ticket: vec![51, 52, 53],
        host: "example.test".into(),
        port: 10,
        expires_in: 30,
    });
    assert!(!format!("{login:?} {create:?}").contains(password));
    assert!(!format!("{ticket:?}").contains("51, 52, 53"));
    let frame = Frame {
        id: 1,
        body: vec![51, 52, 53],
    };
    assert!(!format!("{frame:?}").contains("51, 52, 53"));
    // The log line still names the message and its size.
    assert_eq!(format!("{frame:?}"), "Frame { id: 1, body_len: 3 }");

    // A reader holding part of a body logs its state, never the bytes it buffered.
    let mut reader = FrameReader::new(Direction::ClientToServer, DEFAULT_PRE_LOGIN_FRAME_LIMIT);
    let wire = FrameWriter::new(Direction::ClientToServer, DEFAULT_PRE_LOGIN_FRAME_LIMIT)
        .write(1, &[51, 52, 53, 54])
        .unwrap();
    assert_eq!(reader.read(&mut &wire[..FRAME_HEADER_LEN + 3]).unwrap(), None);
    let debug = format!("{reader:?}");
    assert!(debug.contains("limit: 4096"), "{debug}");
    assert!(debug.contains("body_len: 3"), "{debug}");
    assert!(debug.contains("failed: false"), "{debug}");
    assert!(!debug.contains("51, 52, 53"), "{debug}");
}

#[test]
fn net_011_default_frame_limits_and_compression_threshold_are_the_specified_sizes() {
    // NET-011: 4 KiB before login, 64 KiB client to server and 1 MiB server to client after it.
    assert_eq!(DEFAULT_PRE_LOGIN_FRAME_LIMIT, 4 * 1024);
    assert_eq!(DEFAULT_CLIENT_FRAME_LIMIT, 64 * 1024);
    assert_eq!(DEFAULT_SERVER_FRAME_LIMIT, 1024 * 1024);
    assert_eq!(
        FrameLimits::default(),
        FrameLimits {
            before_login: 4096,
            client_to_server: 65536,
            server_to_client: 1_048_576,
        }
    );
    // NET-012: bodies over 1 KiB are compression candidates.
    assert_eq!(DEFAULT_COMPRESSION_THRESHOLD, 1024);
}

#[test]
fn net_011_body_buffer_never_grows_past_the_declared_length() {
    // A peer that trickles a frame in small pieces must not make the reader reserve more than the
    // frame's length prefix declared (NET-011, T-NET-02), however the pieces fall.
    let direction = Direction::ClientToServer;
    let writer = FrameWriter::new(direction, DEFAULT_CLIENT_FRAME_LIMIT);
    for len in [1, 5, 13, 100, 1000, 4093] {
        let body: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let wire = writer.write(0x0107, &body).unwrap();
        for piece in [1, 3, 7, 64] {
            let mut reader = FrameReader::new(direction, DEFAULT_CLIENT_FRAME_LIMIT);
            let mut frame = None;
            for chunk in wire.chunks(piece) {
                let mut input = chunk;
                if let Some(read) = reader.read(&mut input).unwrap() {
                    frame = Some(read);
                }
                assert!(input.is_empty());
            }
            let frame = frame.unwrap();
            assert_eq!(frame.body, body);
            assert!(
                frame.body.capacity() <= len,
                "body of {len} read in pieces of {piece} reserved {}",
                frame.body.capacity()
            );
        }
    }
}

#[test]
fn net_010_finish_frames_encoded_body_in_place() {
    let writer = FrameWriter::new(Direction::ClientToServer, DEFAULT_PRE_LOGIN_FRAME_LIMIT);
    let message = ClientMessage::Ping(Ping { value: 0x8877_6655 });
    let mut out = Vec::with_capacity(FRAME_HEADER_LEN + message.max_body_len());
    out.resize(FRAME_HEADER_LEN, 0);
    message.encode_into(&mut out, PROTOCOL_VERSION.minor).unwrap();
    let body_pointer = out[FRAME_HEADER_LEN..].as_ptr();
    let stats = allocation_counter::measure(|| {
        writer.finish(message.id(), &mut out).unwrap();
        assert_eq!(out[FRAME_HEADER_LEN..].as_ptr(), body_pointer);
        assert_eq!(out, [7, 0, 0, 0, 0, 4, 0, 0x55, 0x66, 0x77, 0x88]);
    });
    assert_eq!(stats.count_total, 0);

    let before = out.clone();
    let tight_writer = FrameWriter::new(Direction::ClientToServer, 6);
    assert!(matches!(
        tight_writer.finish(message.id(), &mut out),
        Err(FrameError::FrameTooLarge { .. })
    ));
    assert_eq!(out, before);
    let mut short = vec![1, 2, 3];
    assert_eq!(
        writer.finish(message.id(), &mut short),
        Err(FrameError::MissingHeaderSpace)
    );
    assert_eq!(short, [1, 2, 3]);

    let server = FrameWriter::new(Direction::ServerToClient, DEFAULT_SERVER_FRAME_LIMIT);
    let body = vec![42; 2048];
    let mut out = vec![0; FRAME_HEADER_LEN];
    out.extend_from_slice(&body);
    server.finish(4, &mut out).unwrap();
    assert_eq!(out, server.write(4, &body).unwrap());
    assert_eq!(out[4], 1);
}

#[test]
fn net_012_compression_must_save_space_including_size_prefix() {
    let writer = FrameWriter::new(Direction::ServerToClient, DEFAULT_PRE_LOGIN_FRAME_LIMIT)
        .with_compression_threshold(0);
    let mut tied = false;
    for len in 1..64 {
        let body = vec![42; len];
        let zstd_len = zstd::bulk::compress(&body, 3).unwrap().len() + size_of::<u32>();
        let frame = writer.write(4, &body).unwrap();
        tied |= zstd_len == len;
        assert_eq!(frame[4], u8::from(zstd_len < len));
        assert_eq!(frame.len(), FRAME_HEADER_LEN + zstd_len.min(len));
    }
    assert!(tied, "include a case where compression ties the plain wire size");
}

#[test]
fn net_012_reader_decodes_multiple_compressed_frames() {
    let direction = Direction::ServerToClient;
    let limit = DEFAULT_PRE_LOGIN_FRAME_LIMIT;
    let writer = FrameWriter::new(direction, limit);
    let mut reader = FrameReader::new(direction, limit);
    for body in [vec![11; 1300], vec![22; 2700], vec![33; 1970]] {
        let wire = writer.write(4, &body).unwrap();
        assert_eq!(wire[4], 1);
        assert_eq!(
            reader.read(&mut wire.as_slice()).unwrap(),
            Some(Frame { id: 4, body })
        );
    }
}
