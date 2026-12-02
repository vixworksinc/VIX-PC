//! A/B test of leaving programs out (`VICTORY_AB_SKIP=<hash>,<hash>`; off
//! without it; VIX-PC): F7 in the game switches leaving the pipelines with
//! those shaders out on and off, so their cost shows in the frame rate at
//! one place and moment. Starts on. The switch is logged.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The hashes asked for (empty: off).
fn hashes() -> &'static [String] {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    HASHES.get_or_init(|| {
        let value = std::env::var("VICTORY_AB_SKIP").unwrap_or_default();
        let list = super::pipeline::parse_skip_hashes(&value);
        if !list.is_empty() {
            tracing::info!(hashes = ?list, "A/B: F7 switches leaving these programs out (now: left out)");
        }
        list
    })
}

static SKIPPING: AtomicBool = AtomicBool::new(true);
static LAST_POLL_MS: AtomicU64 = AtomicU64::new(0);
static WAS_DOWN: AtomicBool = AtomicBool::new(false);
static CLIPPING: AtomicBool = AtomicBool::new(false);
static WAS_F9: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// Reads F7 at most every 50 ms; a press flips the switch.
fn poll() {
    let now = now_ms();
    let last = LAST_POLL_MS.load(Ordering::Relaxed);
    if now.saturating_sub(last) < 50
        || LAST_POLL_MS.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err()
    {
        return;
    }
    // SAFETY: a plain query of the keyboard.
    let down = unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(i32::from(
            windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F7,
        ))
    } as u16
        & 0x8000
        != 0;
    if down && !WAS_DOWN.swap(true, Ordering::Relaxed) {
        let on = !SKIPPING.fetch_xor(true, Ordering::Relaxed);
        tracing::info!(left_out = on, "A/B: F7 pressed");
    } else if !down {
        WAS_DOWN.store(false, Ordering::Relaxed);
    }
    // SAFETY: as above.
    let f9 = unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(i32::from(
            windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F9,
        ))
    } as u16
        & 0x8000
        != 0;
    if f9 && !WAS_F9.swap(true, Ordering::Relaxed) {
        let on = !CLIPPING.fetch_xor(true, Ordering::Relaxed);
        tracing::info!(clipped = on, "A/B: F9 pressed (the programs run, their draws clipped to one pixel)");
    } else if !f9 {
        WAS_F9.store(false, Ordering::Relaxed);
    }
}

/// Logs the first draws of the A/B programs while they run: what each draw
/// asks of the card.
pub(crate) fn note(
    name: &str,
    kind: &str,
    count: u32,
    instances: u32,
    topology: u32,
    viewport: Option<&windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT>,
) {
    static LOGGED: AtomicU64 = AtomicU64::new(0);
    let hashes = hashes();
    if hashes.is_empty() || !hashes.iter().any(|h| name.contains(h.as_str())) {
        return;
    }
    if LOGGED.fetch_add(1, Ordering::Relaxed) >= 60 {
        return;
    }
    let (w, h) = viewport.map_or((0.0, 0.0), |v| (v.Width, v.Height));
    tracing::info!(pipeline = name, kind, count, instances, topology, viewport_w = w, viewport_h = h, "A/B: a draw of a program tested");
}

/// The card's own counts for the tested programs' draws: pipeline
/// statistics queries around each, resolved by a thread of their own every
/// two seconds on the host queue and logged (the first rows only).
mod stats {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::core::Interface;

    const SLOTS: u32 = 512;
    const ROW: u64 = std::mem::size_of::<D3D12_QUERY_DATA_PIPELINE_STATISTICS>() as u64;

    pub(super) struct Ring {
        heap: ID3D12QueryHeap,
        back: ID3D12Resource,
        data: *const D3D12_QUERY_DATA_PIPELINE_STATISTICS,
        /// What each slot's draw was: name, kind, max records.
        what: std::sync::Mutex<Vec<Option<(String, &'static str, u32)>>>,
        next: AtomicU64,
    }
    // SAFETY: D3D12 objects are free-threaded; `data` maps a readback
    // buffer that lives forever.
    unsafe impl Send for Ring {}
    unsafe impl Sync for Ring {}

    pub(super) fn ring() -> Option<&'static Ring> {
        static RING: OnceLock<Option<Ring>> = OnceLock::new();
        RING.get_or_init(|| {
            let host = crate::host::host()?;
            let device = &host.device;
            let mut heap: Option<ID3D12QueryHeap> = None;
            let mut back: Option<ID3D12Resource> = None;
            let mut data = std::ptr::null_mut();
            // SAFETY: plain creation and a persistent mapping.
            unsafe {
                device
                    .CreateQueryHeap(
                        &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS, Count: SLOTS, NodeMask: 0 },
                        &mut heap,
                    )
                    .ok()?;
                device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                            Width: u64::from(SLOTS) * ROW,
                            Height: 1,
                            DepthOrArraySize: 1,
                            MipLevels: 1,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                            ..Default::default()
                        },
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        None,
                        &mut back,
                    )
                    .ok()?;
                back.as_ref()?.Map(0, None, Some(&mut data)).ok()?;
            }
            std::thread::Builder::new().name("victory-ab-stats".into()).spawn(sweeper).ok();
            Some(Ring {
                heap: heap?,
                back: back?,
                data: data.cast(),
                what: std::sync::Mutex::new(vec![None; SLOTS as usize]),
                next: AtomicU64::new(0),
            })
        })
        .as_ref()
    }

    pub(super) fn begin(list: &ID3D12GraphicsCommandList, name: &str, kind: &'static str, max: u32) -> Option<u32> {
        let ring = ring()?;
        let slot = (ring.next.fetch_add(1, Ordering::Relaxed) % u64::from(SLOTS)) as u32;
        ring.what.lock().unwrap_or_else(|e| e.into_inner())[slot as usize] = Some((name.to_owned(), kind, max));
        // SAFETY: an open list; the query is in the heap.
        unsafe { list.BeginQuery(&ring.heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, slot) };
        Some(slot)
    }

    pub(super) fn end(list: &ID3D12GraphicsCommandList, slot: Option<u32>) {
        let (Some(slot), Some(ring)) = (slot, ring()) else { return };
        // SAFETY: an open list; the query was begun in it.
        unsafe { list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, slot) };
    }

    fn sweeper() {
        let Some(ring) = ring() else { return };
        let Some(host) = crate::host::host() else { return };
        // SAFETY: plain creation.
        let made = unsafe {
            (|| -> windows::core::Result<_> {
                let allocator: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                let list: ID3D12GraphicsCommandList =
                    host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                list.Close()?;
                let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
                Ok((allocator, list, fence))
            })()
        };
        let Ok((allocator, list, fence)) = made else { return };
        let mut value = 0u64;
        let mut logged = 0u32;
        let mut seen = vec![[0u64; 3]; SLOTS as usize];
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            // Only slots used since the start: the others were never begun.
            let used = ring.next.load(Ordering::Relaxed).min(u64::from(SLOTS)) as u32;
            if used == 0 {
                continue;
            }
            value += 1;
            // SAFETY: our own idle list, allocator and fence; the wait blocks
            // this thread only.
            let ok = unsafe {
                allocator.Reset().is_ok()
                    && list.Reset(&allocator, None).is_ok()
                    && {
                        list.ResolveQueryData(&ring.heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, 0, used, &ring.back, 0);
                        list.Close().is_ok()
                    }
                    && list.cast::<ID3D12CommandList>().is_ok_and(|l| {
                        host.queue().ExecuteCommandLists(&[Some(l)]);
                        true
                    })
                    && host.queue().Signal(&fence, value).is_ok()
                    && fence.SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default()).is_ok()
            };
            if !ok {
                continue;
            }
            let what = ring.what.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for slot in 0..used as usize {
                // SAFETY: within the mapping; the resolve above ran.
                let s = unsafe { ring.data.add(slot).read_volatile() };
                let key = [s.IAVertices, s.VSInvocations, s.PSInvocations];
                if key == [0, 0, 0] || key == seen[slot] || logged >= 80 {
                    continue;
                }
                seen[slot] = key;
                logged += 1;
                let (name, kind, max) = what[slot].clone().unwrap_or_default();
                tracing::info!(
                    pipeline = name,
                    kind,
                    max_records = max,
                    vertices = s.IAVertices,
                    primitives = s.IAPrimitives,
                    vertex_shader_runs = s.VSInvocations,
                    primitives_to_raster = s.CInvocations,
                    primitives_drawn = s.CPrimitives,
                    pixel_shader_runs = s.PSInvocations,
                    "A/B: what one draw of a program tested cost the card"
                );
            }
        }
    }
}

/// Around a draw of the A/B programs (when they run): the card's counts of it.
pub(crate) fn stats_begin(
    list: &windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,
    name: &str,
    kind: &'static str,
    max: u32,
) -> Option<u32> {
    let hashes = hashes();
    if hashes.is_empty() || !hashes.iter().any(|h| name.contains(h.as_str())) {
        return None;
    }
    stats::begin(list, name, kind, max)
}

pub(crate) fn stats_end(list: &windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList, slot: Option<u32>) {
    if slot.is_some() {
        stats::end(list, slot);
    }
}

/// Whether a pipeline with these shaders is left out now.
pub(crate) fn left_out(shaders: &[std::sync::Arc<crate::pipeline::Shader>]) -> bool {
    let hashes = hashes();
    if hashes.is_empty() {
        return false;
    }
    poll();
    SKIPPING.load(Ordering::Relaxed) && shaders.iter().any(|s| hashes.contains(&s.hash))
}

/// Whether to log what this draw of an A/B program reads (its first 6).
#[cfg(feature = "diagnostics")]
pub(crate) fn first_reads(name: &str) -> bool {
    static LOGGED: AtomicU64 = AtomicU64::new(0);
    let hashes = hashes();
    !hashes.is_empty() && hashes.iter().any(|h| name.contains(h.as_str())) && LOGGED.fetch_add(1, Ordering::Relaxed) < 6
}

/// Logs the draw state a tested program's host pipeline is made with.
pub(crate) fn note_state(
    name: &str,
    d: &windows::Win32::Graphics::Direct3D12::D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    depth_bounds: bool,
) {
    let hashes = hashes();
    if hashes.is_empty() || !hashes.iter().any(|h| name.contains(h.as_str())) {
        return;
    }
    let z = &d.DepthStencilState;
    let r = &d.RasterizerState;
    let b = &d.BlendState.RenderTarget[0];
    tracing::info!(
        pipeline = name,
        depth = z.DepthEnable.as_bool(),
        depth_write = z.DepthWriteMask.0,
        depth_func = z.DepthFunc.0,
        stencil = z.StencilEnable.as_bool(),
        stencil_read_mask = z.StencilReadMask,
        front_stencil = ?(z.FrontFace.StencilFunc.0, z.FrontFace.StencilPassOp.0, z.FrontFace.StencilFailOp.0, z.FrontFace.StencilDepthFailOp.0),
        back_stencil = ?(z.BackFace.StencilFunc.0, z.BackFace.StencilPassOp.0, z.BackFace.StencilFailOp.0, z.BackFace.StencilDepthFailOp.0),
        depth_bounds,
        cull = r.CullMode.0,
        depth_clip = r.DepthClipEnable.as_bool(),
        conservative = r.ConservativeRaster.0,
        dsv_format = d.DSVFormat.0,
        targets = d.NumRenderTargets,
        rt0_format = d.RTVFormats[0].0,
        blend = b.BlendEnable.as_bool(),
        write_mask = b.RenderTargetWriteMask,
        "A/B: the draw state of a program tested"
    );
}

/// Whether a draw of this pipeline is clipped to one pixel now (F9): its
/// vertices still run, almost nothing is rasterized.
pub(crate) fn clipped(name: &str) -> bool {
    let hashes = hashes();
    if hashes.is_empty() || !hashes.iter().any(|h| name.contains(h.as_str())) {
        return false;
    }
    poll();
    CLIPPING.load(Ordering::Relaxed)
}
