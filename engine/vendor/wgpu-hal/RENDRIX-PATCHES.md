# Rendrix patches to wgpu-hal 25.0.2

Unmodified crates.io source except for one change, marked `RENDRIX PATCH`.

* `src/metal/device.rs` (`Device::wait`) and `src/metal/mod.rs` (`Fence`, `Queue::submit`):
  replaced the 1 ms `thread::sleep` polling loop in `Device::wait` with `MTLCommandBuffer::wait_until_completed()`
  for unbounded waits (`u32::MAX`, used by `wgpu::PollType::Wait`) and a `Condvar` notified by the
  command buffer's completion handler for finite timeouts. On macOS, `thread::sleep(1ms)` woke after
  ~1.25 ms due to timer coalescing, adding >1.2 ms of artificial latency to every GPU wait
  (benchmarks, `render_to_rgba`, screenshots, WebGPU buffer readbacks).

Drop this copy when wgpu is upgraded to a release that waits on Metal command buffers without polling.
