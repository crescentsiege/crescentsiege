#![no_main]

use cs_pack::audio::{AudioSource, encode_opus};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let (path, format) = match bytes {
        [b'O', ..] => ("tone.ogg", AudioSource::Vorbis),
        [b'f', ..] => ("tone.flac", AudioSource::Flac),
        _ => ("tone.wav", AudioSource::Wav),
    };
    let id = path.parse().expect("fixed asset ID");
    let _ = encode_opus(bytes, &id, format, 32);
    if format == AudioSource::Vorbis {
        let mut repaired = bytes.to_vec();
        if repair_ogg_checksums(&mut repaired) {
            let _ = encode_opus(&repaired, &id, format, 32);
        }
    }
});

// Let mutations of Vorbis packets reach the decoder past Ogg's page checksum.
fn repair_ogg_checksums(mut input: &mut [u8]) -> bool {
    while !input.is_empty() {
        let [b'O', b'g', b'g', b'S', ..] = input else {
            return false;
        };
        let Some(&segments) = input.get(26) else {
            return false;
        };
        let end_of_lacing = 27 + usize::from(segments);
        let Some(laces) = input.get(27..end_of_lacing) else {
            return false;
        };
        let body_size: usize = laces.iter().map(|&lace| usize::from(lace)).sum();
        let Some((page, remaining)) = input.split_at_mut_checked(end_of_lacing + body_size) else {
            return false;
        };
        page[22..26].fill(0);
        let mut crc: u32 = 0;
        for &byte in page.iter() {
            crc ^= u32::from(byte) << 24;
            for _ in 0..8 {
                let polynomial = if crc & 0x8000_0000 != 0 { 0x04c1_1db7 } else { 0 };
                crc = (crc << 1) ^ polynomial;
            }
        }
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        input = remaining;
    }
    true
}
