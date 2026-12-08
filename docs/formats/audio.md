# Audio assets

Specs 1B and 25 define packaged sound and music (AUF-001, AUF-003, AUF-004, AUD-003).
Package Ogg Opus as `.opus` and native FLAC as `.flac`. WAV and Vorbis `.ogg` are authoring
sources under the spec #35 item 1 default.

## Validation

`cs_formats::audio::validate` takes the encoded bytes and returns the codec, channel count,
native frame rate, declared frame count, loop points, and gain. It accepts mono or stereo assets
up to 64 MiB and 30 minutes. One frame holds a sample for each channel.

- **Ogg Opus** uses a single complete logical stream with `OpusHead` and `OpusTags`, mapping family
  0 or 1, and one end-of-stream page. The validator checks page checksums, serial and sequence
  numbers, lacing, and granule progression against packet durations. It computes duration in
  48 kHz frames relative to the first decoded frame, accounting for pre-skip and end trimming.
  Audio packets are capped at 61,440 bytes. Continued comment pages are read without assembling
  the header in memory. See [RFC 3533](https://www.rfc-editor.org/rfc/rfc3533),
  [RFC 7845](https://www.rfc-editor.org/rfc/rfc7845), and [RFC 6716](https://www.rfc-editor.org/rfc/rfc6716).
- **FLAC** starts with `STREAMINFO` and can include a Vorbis comment block. A zero total-sample
  count means the length is unknown. The decoder enforces the duration limit during playback
  and checks the actual loop end at EOF for these files. See
  [RFC 9639](https://www.rfc-editor.org/rfc/rfc9639).

The headless validator checks container framing and metadata. The runtime also checks Opus
packet payloads and FLAC frames as it decodes them. The vetted Claxon decoder supports explicit
8-, 12-, 16-, 20-, and 24-bit FLAC frame depths.

## Loop points and gain

Comment names are ASCII case-insensitive. Each recognized field can occur once and occupy up to
128 bytes including its name and delimiter. Unknown comments are ignored.

| Comment | Value | Meaning |
| --- | --- | --- |
| `CS_LOOP_START` | Unsigned decimal frame index | First frame of the loop, inclusive |
| `CS_LOOP_END` | Unsigned decimal frame index | End of the loop, exclusive |
| `CS_GAIN` | Finite decimal dB | Playback gain, default 0 dB |

Supply both loop points together. The start must precede the end, and the end may equal the asset
length. Count FLAC positions at the encoded rate and Opus positions at 48 kHz after pre-skip,
starting at the asset's first playable frame. The decoder applies `10^(dB/20)` to its PCM and includes the
Opus header's signed Q7.8 dB output gain in the total.

## Playback API

`cs_audio::decode::SoundCache` decodes short sounds on the loading side and returns a shared
`Arc<DecodedSound>` per asset key. A package's cache can be dropped when that package is replaced.
For music and long sound loops, `StreamDecoder` pulls PCM in small chunks from shared compressed bytes.
Each stream has independent codec and seek state. Backward seeking replays from the start to recover the
codec and resampler history for a sample-exact repeat. Callers split reads at the exclusive loop end
and seek back to the loop start when wrapping.

Both paths produce interleaved `f32` PCM at 48 kHz and preserve the asset's channel count. FLAC at other
rates uses band-limited sinc resampling. Output length and loop end round up to the next mixer frame,
and the loop start rounds down. Mono-to-stereo placement is the mixer's responsibility.

## Tests

T-AUF-01 generates synthetic FLAC and encodes sine waves with the bundled libopus. T-AUF-02 checks 100
loop wraps against the exact decoded frame range. The fuzz corpora contain brief synthetic 500 Hz tones
generated with FFmpeg's `sine` source and encoded with libopus or the reference FLAC encoder.
