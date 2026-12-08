//! `EXT_meshopt_compression` interoperability: streams and filter outputs produced once by the reference
//! meshoptimizer library (vertex codec version 0, triangle and sequence codecs version 1, scalar filters)
//! from synthetic data, decoded here; and this crate's encoders round-tripped through its decoders.
//! The vectors were generated from synthetic inputs only (TST-002).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::gltf::meshopt::{
    self, MeshoptError, MeshoptFilter, MeshoptMode, decode_filter_exponential, decode_filter_octahedral,
    decode_filter_quaternion, decode_index_buffer, decode_index_sequence, decode_vertex_buffer,
    encode_index_buffer, encode_index_sequence, encode_vertex_buffer,
};

fn unhex(parts: &[&str]) -> Vec<u8> {
    let s: String = parts.concat();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn words(b: &[u8]) -> Vec<u32> {
    b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect()
}

// vertex v0, 40 x 12 bytes
const VERTEX12_DATA: &[&str] = &[
    "0000803f0000000000000000a50a783fcdcccc3c77577d3e40a9603fcdcc4c3d4477f53ef64f3b3f9a99993de17f2e3f",
    "40510a3fcdcccc3da46a573fef71a13e0000003ea8f0723faade903d9a99193ed55b7f3f228636be3333333e81e67b3f",
    "3311d5becdcc4c3eb7c7683ffdcf20bf6766663ece2f473fbf174dbf0000803e7835193f159f6cbfcdcc8c3e1269c33e",
    "26707dbf9a99993ec381103e487f7ebf6766a63e6995ddbda0bb6fbf3333b33edc99b3be2e1052bf0000c03ed85112bf",
    "305527bfcdcccc3ecfbd41bf9465e4be9a99d93e061e65bfdbda57be6766e63e6a3f7abfb7041a3d3333f33ea7d17fbf",
    "2c3c913e0000003f107c75bf0918033f6766063f22e35bbf626b353fcdcc0c3f4a9e34bf1b775c3f3333133f941e02bf",
    "b8cd753f9a99193f8c0f8fbeebdb7f3f0000203feee607bda6017a3f6766263f6a485c3e109c643fcdcc2c3f2d6ce63e",
    "bdff403f3333333f4630283f7b63113f9a99393f6eb5523f2f7ab13e0000403fc420703f2392d43d6766463f079e7e3f",
    "f6fd14becdcc4c3f95467d3fc180c5be3333533fca2f6c3f741d1abf9a99593fa7694c3f81e547bf0000603fe9ed1f3f",
    "d53f69bf6766663f3201d33e92197cbfcdcc6c3f1610323ead467fbf3333733fd5e899bd979472bf9a99793f0598a3be",
];
const VERTEX12_ENC: &[&str] = &[
    "a01f00b5c99394a189f0226b7bac2244b0e304c88e47ea45b28dc56689d4a5839717ffff00005969991aa885362b1f00",
    "14c1b30440daafe98390ef5d1e78aa8a20ea547047a618ac1c4cc9c6c82e30ffff0000d6f9c56fb44b5a9c1f000f2f49",
    "61d121b3c1965a3e22021d395585e679eee4644e3214092b475dbf46ffff0000809daa5a442606191500172000fd13a0",
    "0005fec8000000fd1f006500656666cbcdcbcbcd65656567656565656765ceccccceccceccccceccceffff0000ccccce",
    "ccceccccce1f006700656668cdcbcdcbcb67656565656765656565ccccceccceccccceccceccffff0000cccecccecccc",
    "cecc2b0067ff9a66683234323434181a1a1a1afffffccececcecec181a1a1a1acececcec000000000538200000780080",
    "00001f00ee65c579085aa76c2eabcb9db3e607116ec87ad22450940fc4f8793250ac86ffff0000e36a4584923781601f",
    "00ae401029f3d6e93dd00c683028088fd8c242dba9ce89ff1d51c44877f5d6fcffff0000af2d74f7281e4f9f1f00faf0",
    "7252361a0725415bab9a6553be5e482a0a13334d63e5f0aaeb84543c1c7fff0000213f5997bece14153200013a7cfe00",
    "005c80fd004e0000fe00000000000000000000000000000000000000000000803f0000000000000000",
];
const VERTEX4_DATA: &[&str] = &[
    "e7dcdf0e18ce311f235d53016b6f9b168281e49162a82799d255a174ce217d61cf3636e47b4979bfb6f1b0ed281c4098",
    "ffb299d633434107c3fcfd2aac654d2f01d5f29b60980d093f2959ebae2d99fc",
];
const VERTEX4_ENC: &[&str] = &[
    "a007006216902e3fe00702a776e45168df2dff000000aabe41de07001be124244ea5672a26af56d3dd8dd2ff000000e0",
    "79dd080700a444909286f4478d866edfb2af87a0ff000000b53698800700223b2af6104925f9495ca97c62460aff0000",
    "00d8dc3b2200000000000000000000000000000000000000000000000000000000e7dcdf0e",
];
// triangles (reference encoder; the decoded order may rotate triangles)
const TRI_ENC: &[&str] =
    &["e1fe1e001e001e001ede0e061e051e041ede0e041e041e041ef00a007687566778a9866589689801690000"];
const TRI_DEC: &[u32] = &[
    0, 5, 1, 1, 5, 6, 1, 6, 2, 2, 6, 7, 2, 7, 3, 3, 7, 8, 3, 8, 4, 4, 8, 9, 6, 5, 10, 6, 10, 11, 6, 11, 7, 7,
    11, 12, 7, 12, 8, 8, 12, 13, 8, 13, 9, 9, 13, 14, 11, 10, 15, 11, 15, 16, 11, 16, 12, 12, 16, 17, 12, 17,
    13, 13, 17, 18, 13, 18, 14, 14, 18, 19,
];
const SEQ_DATA: &[u32] = &[0, 1, 2, 2, 1, 3, 100, 101, 7, 65000, 3, 4];
const SEQ_ENC: &[&str] = &["d1000404000208910305108dec0f0e0400000000"];
// filters: input, scalar reference output
const OCT8_IN: &[&str] = &["f7647feec3ea7fdf78827f3be77c7fd528d27fecffea7fbc27557ff81d617fc1"];
const OCT8_OUT: &[&str] = &["f57d16ee9ddc47df01f9813bfc7ce5d545b047ecffe67cbc357304f8247a01c1"];
const OCT16_IN: &[&str] = &[
    "9e4503d7ff7f38ec11230547ff7fc27d2d676555ff7f874a8e3f6d8fff7fe1e817df2e78ff7f2783a469fddcff7fb1c0",
    "f1ba09bdff7ff4916abca3e4ff7fd2c9",
];
const OCT16_OUT: &[&str] = &[
    "d46b84c0f01a38ec9e369d6e2022c27dd145ad28bb9c874a1a18499bc6b4e1e8dcf55f7b71df2783607b57e235efb1c0",
    "56a47ba7f2f3f491f09340d4d634d2c9",
];
const QUAT_IN: &[&str] = &[
    "91033ef95900fd07aefbfaf92604fc077bfaadffc705fc070203ab070f00fd0777faf9049304fe0711041501f606fc07",
    "10011e052dfafc0755032d0600faff07",
];
const QUAT_OUT: &[&str] = &[
    "ef03455e5e2882b37d5419cfd2bbf52e805a86c155fc6541aa00b2570c22cb564938c6334c5159c1eb58072e3f0cca4e",
    "665c070cec3914beb725e74516bce849",
];
const EXP_IN: &[&str] = &["01000000fdffff02404b4cecffffff827b00000a00000003ffff7f0000008001"];
const EXP_OUT: &[&str] = &["0000803f000040c180969840000080800000f64700000000feffff4a000080cb"];

#[test]
fn t_mesh_01_reference_vertex_streams_decode() {
    let data = unhex(VERTEX12_DATA);
    let enc = unhex(VERTEX12_ENC);
    assert_eq!(decode_vertex_buffer(&enc, 40, 12).unwrap(), data);
    let data = unhex(VERTEX4_DATA);
    let enc = unhex(VERTEX4_ENC);
    assert_eq!(decode_vertex_buffer(&enc, 20, 4).unwrap(), data);
}

#[test]
fn t_mesh_01_reference_index_streams_decode() {
    let enc = unhex(TRI_ENC);
    assert_eq!(
        words(&decode_index_buffer(&enc, TRI_DEC.len(), 4).unwrap()),
        TRI_DEC
    );
    let enc = unhex(SEQ_ENC);
    assert_eq!(
        words(&decode_index_sequence(&enc, SEQ_DATA.len(), 4).unwrap()),
        SEQ_DATA
    );
}

#[test]
fn reference_filters_match() {
    for (input, output, f) in [
        (OCT8_IN, OCT8_OUT, MeshoptFilter::Octahedral),
        (OCT16_IN, OCT16_OUT, MeshoptFilter::Octahedral),
        (QUAT_IN, QUAT_OUT, MeshoptFilter::Quaternion),
        (EXP_IN, EXP_OUT, MeshoptFilter::Exponential),
    ] {
        let mut d = unhex(input);
        match f {
            MeshoptFilter::Octahedral => {
                let stride = if input == OCT8_IN { 4 } else { 8 };
                decode_filter_octahedral(&mut d, stride);
            }
            MeshoptFilter::Quaternion => decode_filter_quaternion(&mut d),
            _ => decode_filter_exponential(&mut d),
        }
        assert_eq!(d, unhex(output), "{f:?}");
    }
}

#[test]
fn filters_through_decode() {
    // The vertex codec carries filtered data unchanged; decode() then applies the filter.
    let raw = unhex(QUAT_IN);
    let enc = encode_vertex_buffer(&raw, 8).unwrap();
    let out = meshopt::decode(
        MeshoptMode::Attributes,
        MeshoptFilter::Quaternion,
        raw.len() / 8,
        8,
        &enc,
        1 << 20,
    )
    .unwrap();
    assert_eq!(out, unhex(QUAT_OUT));
    assert!(
        meshopt::decode(
            MeshoptMode::Attributes,
            MeshoptFilter::Quaternion,
            raw.len() / 4,
            4,
            &enc,
            1 << 20
        )
        .is_err()
    );
    assert!(
        meshopt::decode(
            MeshoptMode::Triangles,
            MeshoptFilter::Octahedral,
            3,
            4,
            &enc,
            1 << 20
        )
        .is_err()
    );
    assert!(matches!(
        meshopt::decode(
            MeshoptMode::Attributes,
            MeshoptFilter::None,
            1 << 20,
            8,
            &enc,
            1 << 20
        ),
        Err(MeshoptError::TooLarge(_))
    ));
}

#[test]
fn encoders_round_trip() {
    let tri = TRI_DEC.to_vec();
    let enc = encode_index_buffer(&tri).unwrap();
    assert_eq!(words(&decode_index_buffer(&enc, tri.len(), 4).unwrap()), tri);
    let enc = encode_index_sequence(SEQ_DATA).unwrap();
    assert_eq!(
        words(&decode_index_sequence(&enc, SEQ_DATA.len(), 4).unwrap()),
        SEQ_DATA
    );
    let data = unhex(VERTEX12_DATA);
    let enc = encode_vertex_buffer(&data, 12).unwrap();
    assert_eq!(decode_vertex_buffer(&enc, 40, 12).unwrap(), data);
}

#[test]
fn truncated_and_padded_streams_are_refused() {
    let enc = unhex(VERTEX12_ENC);
    for cut in 1..8 {
        assert!(decode_vertex_buffer(&enc[..enc.len() - cut], 40, 12).is_err());
    }
    let mut long = enc.clone();
    long.push(0);
    assert!(decode_vertex_buffer(&long, 40, 12).is_err());
    let enc = unhex(TRI_ENC);
    assert!(decode_index_buffer(&enc[..enc.len() - 1], TRI_DEC.len(), 4).is_err());
    let enc = unhex(SEQ_ENC);
    assert!(decode_index_sequence(&enc[..enc.len() - 1], SEQ_DATA.len(), 4).is_err());
}
