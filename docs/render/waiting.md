# Waiting and polling in the renderer

The renderer never waits without a bound and never spins on a condition. Each wait
either blocks on something that wakes it (a GPU fence, a channel) or has a time
limit and returns an error that names the operation and the limit.

## Rules

- **GPU work.** Wait with `wgpu::PollType::Wait { submission_index, timeout }` and
  give a timeout. Do not loop on `PollType::Poll`. A buffer-map callback can run
  on another thread that polls the same device. After the wait, receive the
  callback's result with `recv_timeout`, not `try_recv`
  (`OffscreenTarget::read_back`).
- **Worker results.** Use `recv_timeout` on the result channel. `try_recv` is for
  draining what has already arrived inside a frame.
- **Frame uploads.** `TextureCache::upload_frame` and `MeshCache::upload_frame`
  never block. Call them once per frame.
- **Timeouts.** A timeout returns `RenderError::Timeout`, `TextureError::Timeout`
  or `MeshLoadError::Timeout`. Each one names the operation and the limit.

## Waiting for streamed assets

A loading screen, tool or test that has to wait for assets uses these calls. Do
not loop on `upload_frame` with `sleep`.

| Call | Behaviour |
| --- | --- |
| `TextureCache::wait_for_worker(timeout)` | Returns at once if uploads are queued or no job is in flight. Otherwise it sleeps until a worker result arrives and applies it. `Ok(false)` means the cache is idle. |
| `TextureCache::finish_pending(timeout)` | Runs frames and waits between them until no load or upload is pending. Returns `TextureError::Timeout` when the limit passes. |
| `MeshCache::wait_for_worker(timeout)` | The same for the mesh worker. |
| `MeshCache::finish(handle, timeout)` | Runs frames until the handle is ready or has failed. |
| `has_pending_work()` (both caches) | True while any load is queued, decoding or uploading. |

If `wait_for_worker` returns `Ok(false)` while a handle is still loading, no
pending work can finish that handle. Report it as an error. Waiting longer does
not help.

## Progress guarantees (TEX-014)

- `UploadQueue` accepts only jobs of 1 to `budget` bytes. Every job therefore
  fits in an empty frame. Each `upload_frame` on a non-empty queue writes at
  least one job, so a queue of `n` jobs drains in at most `n` frames.
- `TextureCache` checks every mip chunk against the budget before it queues
  any of them. A texture with a chunk that cannot be queued fails and keeps its
  placeholder. Before this check, the chunk that switches a texture to ready
  could be dropped, and the texture stayed in `Loading` forever.
- The texture and mesh workers catch panics from the caller's loader and from
  decoding. They report the panic as a failed load, so a job is never counted
  as in flight forever. If every texture worker thread exits anyway, the cache
  fails the outstanding loads and reports `TextureError::WorkersDisconnected`.
- `TextureCache` reads its pending uploads from the upload queue itself, not
  from separate counters that could drift.

## One headless device per process

`GpuDevice::headless()` (and therefore `OffscreenTarget::new`) returns a shared
device for the whole process. The device is opened on first use and stays open
until the process exits. If the device fails or is lost, the next call opens a
new one. Device creation is serialised.

**Why.** Each test used to open and destroy its own device. On a heavily loaded
machine with the NVIDIA Vulkan driver, `cargo test -p cs-render` then hung at
full CPU about once in every three to four runs. The stack traces showed the
same thing every time:

1. A test thread was in `vkDestroyDevice`, waiting for a driver thread. That
   driver thread had been created with the device and was spinning at 100%
   CPU.
2. Every other test thread was blocked on the Vulkan loader's lock. That
   includes calls that set debug names, create objects or destroy other
   devices.

## GPU test watchdog

Every GPU integration test runs its body through `tests/common::gpu_test`. A test
that has not finished within 120 s fails with a message naming the test. It does
not keep the test binary running forever.

To reproduce load-dependent problems, run the test binaries several at a time
next to CPU-burning processes, each under `timeout`. For a hang, the threads'
states and CPU times are in `/proc/<pid>/task/*/stat`. Get stacks by starting
the test binary under `gdb` and stopping it with `SIGUSR1`. With
`ptrace_scope = 1`, `gdb -p` cannot attach to a process that gdb did not start.
