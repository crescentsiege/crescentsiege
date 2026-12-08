# GPU textures

`cs_render::texture` loads KTX2 textures and `.cstexseq` texture sequences onto the GPU on top of
`ResourceCache` and `UploadQueue` (`TEX-010`–`TEX-014`, `TEX-020`–`TEX-021`, `REN-003`).

## Cache and loader

Create a [`TextureCache`] with a [`GpuDevice`], a [`TextureCacheConfig`], and a caller-supplied
asset-byte loader closure `Fn(&AssetId) -> Result<Vec<u8>, E> + Send + Sync + 'static`. In the
client this closure wraps `cs_pack_core::Resolver::read` (`PKG-072`); tests supply an in-memory map
or synthetic closure without needing packages.

Use `TextureCacheConfig::from_settings(&render_settings, profile_settings.color_pipeline)` to inherit
`render.texture_quality` (`TEX-012`), `render.upload_budget_mib` (`REN-003`), and the active colour
pipeline (`REN-010`).

- `load(id)` and `load_with_kind(id, kind)` share a single live `TextureHandle` per `AssetId`.
- `load_sequence(id)` shares a single live `TextureSequenceHandle` per `AssetId`.
- `load_asset(id)` returns `TextureAsset::Sequence` for `.cstexseq` IDs and `TextureAsset::Static`
  for KTX2 IDs so materials can bind either through `TextureAsset::view_at(time_seconds)` (`TEX-020`).
- Dropping the last handle to a texture immediately drops its `wgpu::Texture` (including any
  in-progress multi-frame upload). Call `prune()` periodically to reclaim expired weak keys.

## Worker pool and budgeted uploads

Parsing (`cs_formats::texture::read`) and preparation (`cs_formats::texture::prepare`, including zstd
inflation, Basis Universal transcoding, legacy 16-bit expansion, and quality mip dropping) run on a
bounded, configurable worker thread pool (`worker_threads`, `max_in_flight`).

Call `TextureCache::upload_frame()` once before recording each frame:

1. Completed worker results are drained without blocking.
2. Prepared mip chains are split into chunks that fit within `upload_budget` (whole mip level, layer
   slices, or block-row strips) and enqueued into `UploadQueue`.
3. Up to `upload_budget` bytes are written to the GPU via `wgpu::Queue::write_texture`.
4. A texture switches atomically from its placeholder view to the real GPU texture once its final
   chunk has been uploaded.

Until ready, `TextureHandle::view()` returns a 1×1 placeholder matching the requested view dimension
(`D2`, `Cube`, or `D2Array`): mid-grey `[128, 128, 128, 255]` initially, or the texture's
`cs.average_rgba` metadata texel during multi-frame uploads or slow decompression (`TEX-014`).

## Formats, shapes, and non-block-aligned dimensions

`map_gpu_format` maps the `PixelFormat` chosen by `cs_formats::texture::prepare` to `wgpu::TextureFormat`:

| Prepared format | Linear colour space | sRGB in `Gamma` pipeline | sRGB in `Linear` pipeline |
| --- | --- | --- | --- |
| `Bc1Rgb`, `Bc1Rgba` | `Bc1RgbaUnorm` | `Bc1RgbaUnorm` | `Bc1RgbaUnormSrgb` |
| `Bc2` | `Bc2RgbaUnorm` | `Bc2RgbaUnorm` | `Bc2RgbaUnormSrgb` |
| `Bc3` | `Bc3RgbaUnorm` | `Bc3RgbaUnorm` | `Bc3RgbaUnormSrgb` |
| `Bc4Unorm` / `Bc4Snorm` | `Bc4RUnorm` / `Bc4RSnorm` | `Bc4RUnorm` / `Bc4RSnorm` | `Bc4RUnorm` / `Bc4RSnorm` |
| `Bc5Unorm` / `Bc5Snorm` | `Bc5RgUnorm` / `Bc5RgSnorm` | `Bc5RgUnorm` / `Bc5RgSnorm` | `Bc5RgUnorm` / `Bc5RgSnorm` |
| `Bc7` | `Bc7RgbaUnorm` | `Bc7RgbaUnorm` | `Bc7RgbaUnormSrgb` |
| `Rgba8` | `Rgba8Unorm` | `Rgba8Unorm` | `Rgba8UnormSrgb` |
| `Bgra8` | `Bgra8Unorm` | `Bgra8Unorm` | `Bgra8UnormSrgb` |
| `R8` | `R8Unorm` | `R8Unorm` | `R8Unorm` |

wgpu 30 does not expose Vulkan packed 16-bit colour formats, so `DeviceCaps` leaves those flags
disabled and `prepare` expands `R5G6B5`, `A1R5G5B5`, and `A4R4G4B4` into exact `Rgba8` (`TEX-010`).
Native BC1–BC3 block bytes are uploaded unchanged (`TEX-011`).

- `TextureShape::D2`, `Cube`, and `D2Array { layers }` create views with `TextureViewDimension::D2`,
  `Cube` (6 faces in `+X, -X, +Y, -Y, +Z, -Z` order), and `D2Array` respectively.
- Uncompressed non-power-of-two and non-square textures use their exact dimensions (`TEX-013`).
- `wgpu` requires compressed (BC1–BC7) mip-0 extents to be multiples of the 4×4 block size. When a
  compressed texture's logical top level (including after quality mip dropping) is not a multiple of
  4, the GPU texture is allocated at `div_ceil(4) * 4` physical dimensions while `LoadedTextureInfo`
  records both the logical `width`/`height`, the `physical_width`/`physical_height`, and `uv_scale`
  (`[width / physical_width, height / physical_height]`) for shaders.

## Error handling

Loader failures, corrupt KTX2 or `.cstexseq` assets, and device-limit or row-budget violations never
panic (`ARCH-121`). Each failing `AssetId` logs one `tracing::error!` entry per cache instance and
keeps serving its placeholder view.

## Verification

Run the off-screen GPU texture acceptance tests without a window:

```sh
cargo test -p cs-render --test texture_payloads -- --nocapture
cargo test -p cs-render --test texture_streaming -- --nocapture
```
