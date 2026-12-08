# Texture fixtures

Synthetic test files. They contain no third-party image content.

- `basis-*`, `uastc-*`: tiny 7×5 (and mip) RGBA gradients computed from the pixel coordinates, encoded with the
  Khronos KTX-Software `ktx create --encode basis-lz|uastc` tool (4.4.2, Apache-2.0). `basis-r*`, `basis-rg*`,
  `basis-array*`, `uastc-r*` and `uastc-cube*` follow the same recipe for one- and two-channel data, arrays and
  cube maps.
- `*-transcoded.ktx2`: the same files transcoded by the Khronos reference transcoder
  (`ktx transcode --target bc7|bc1|bc3`). Tests compare `cs_formats::texture::prepare` with them bit for bit.
- `uastc-zstd.ktx2`: `uastc-1-3.ktx2` supercompressed with `ktx deflate --zstd 3`.
- `sequence.cstexseq`: a hand-written texture sequence descriptor.

They also seed the `ktx2_read` and `texseq_parse` fuzz targets.
