//! The card's time per pipeline (`VICTORY_PASS_TIMES=1`; off by default;
//! VIX-PC): which of the title's programs the card spends its frame on.
//!
//! Each draw and dispatch of the title is put between two timestamps of one
//! ring of queries, and the pair is resolved, in the same list right after
//! it, into a mapped readback buffer at the pair's place. A thread of its own
//! adds up, every five seconds, the pairs the card has written since (both
//! stamps there, the second not before the first) by the pipeline each ran,
//! clears them, and logs the pipelines with the most time.
//!
//! What it assumes: the card runs one list's work in order, so a pair spans
//! its draw and whatever overlaps it (work of other draws running beside it
//! is counted for both): the totals rank programs, they do not add up to the
//! frame. A pair whose slot is used again before the thread reads it is lost.
//! It costs two queries and a small copy per draw, so only for measuring.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

/// Pairs in the ring.
const PAIRS: u32 = 1 << 15;

struct Ring {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    data: *mut u64,
    /// The pipeline (its object's address) of each pair, 0: none.
    keys: Vec<AtomicU64>,
    next: AtomicU32,
    names: Mutex<HashMap<u64, String>>,
    frequency: u64,
}

// SAFETY: D3D12 objects are free-threaded; `data` is a persistent mapping
// of a readback buffer that lives as long as the ring (forever).
unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

/// Whether passes are timed.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PASS_TIMES").is_some_and(|v| v == "1"))
}

fn ring() -> Option<&'static Ring> {
    static RING: OnceLock<Option<Ring>> = OnceLock::new();
    RING.get_or_init(|| {
        let host = crate::host::host()?;
        let made = make(&host.device, host.timestamp_frequency());
        match &made {
            Some(_) => {
                tracing::info!(pairs = PAIRS, "the card's time per pipeline is measured (VICTORY_PASS_TIMES)");
                std::thread::Builder::new().name("victory-pass-times".into()).spawn(sweeper).ok();
            }
            None => tracing::warn!("VICTORY_PASS_TIMES: no query heap or readback buffer"),
        }
        made
    })
    .as_ref()
}

fn make(device: &ID3D12Device, frequency: u64) -> Option<Ring> {
    let mut heap: Option<ID3D12QueryHeap> = None;
    // SAFETY: plain creation.
    unsafe {
        device.CreateQueryHeap(
            &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: PAIRS * 2, NodeMask: 0 },
            &mut heap,
        )
    }
    .ok()?;
    let bytes = u64::from(PAIRS) * 16;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut back: Option<ID3D12Resource> = None;
    let mut data = std::ptr::null_mut();
    // SAFETY: plain creation and a persistent mapping of a readback buffer.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut back,
            )
            .ok()?;
        back.as_ref()?.Map(0, None, Some(&mut data)).ok()?;
        std::ptr::write_bytes(data.cast::<u8>(), 0, bytes as usize);
    }
    Some(Ring {
        heap: heap?,
        back: back?,
        data: data.cast(),
        keys: (0..PAIRS).map(|_| AtomicU64::new(0)).collect(),
        next: AtomicU32::new(0),
        names: Mutex::default(),
        frequency: frequency.max(1),
    })
}

/// Before a draw or dispatch of `pipeline` (named `name`): its first stamp.
/// The pair's number, for [`end`].
pub(crate) fn begin(list: &ID3D12GraphicsCommandList, pipeline: usize, name: &str) -> Option<u32> {
    if !on() {
        return None;
    }
    let ring = ring()?;
    let key = pipeline as u64;
    {
        let mut names = ring.names.lock().unwrap_or_else(|e| e.into_inner());
        names.entry(key).or_insert_with(|| name.to_owned());
    }
    let pair = ring.next.fetch_add(1, Ordering::Relaxed) % PAIRS;
    ring.keys[pair as usize].store(key, Ordering::Relaxed);
    // SAFETY: an open list; the query is in the heap.
    unsafe { list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, pair * 2) };
    Some(pair)
}

/// After it: the second stamp. The sweeper resolves every pair at once, on
/// the host queue behind everything sent before it (a resolve in the title's
/// lists came back for few pairs: run 2026-12-01 21:01).
pub(crate) fn end(list: &ID3D12GraphicsCommandList, pair: Option<u32>) {
    let (Some(pair), Some(ring)) = (pair, ring()) else {
        return;
    };
    // SAFETY: an open list; the query is in the heap.
    unsafe { list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, pair * 2 + 1) };
}

/// Its own list, allocator and fence, to resolve the whole heap.
struct Resolver {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    value: u64,
}

fn resolver(device: &ID3D12Device) -> Option<Resolver> {
    // SAFETY: plain creation; the list is closed until used.
    unsafe {
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).ok()?;
        list.Close().ok()?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
        Some(Resolver { allocator, list, fence, value: 0 })
    }
}

/// Resolves every pair into the readback buffer and waits for it.
fn resolve_all(ring: &Ring, r: &mut Resolver, queue: &ID3D12CommandQueue) -> bool {
    r.value += 1;
    // SAFETY: the list and allocator are ours and idle (the last use was
    // waited for); a null event makes the fence wait block this thread.
    unsafe {
        if r.allocator.Reset().is_err() || r.list.Reset(&r.allocator, None).is_err() {
            return false;
        }
        r.list.ResolveQueryData(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, PAIRS * 2, &ring.back, 0);
        if r.list.Close().is_err() {
            return false;
        }
        let Ok(list) = r.list.cast::<ID3D12CommandList>() else {
            return false;
        };
        queue.ExecuteCommandLists(&[Some(list)]);
        if queue.Signal(&r.fence, r.value).is_err() {
            return false;
        }
        r.fence.SetEventOnCompletion(r.value, windows::Win32::Foundation::HANDLE::default()).is_ok()
    }
}

fn sweeper() {
    /// How often the pairs are read (the ring must not come round between).
    const READ: std::time::Duration = std::time::Duration::from_millis(250);
    /// How often the totals are logged.
    const EVERY: std::time::Duration = std::time::Duration::from_secs(5);
    let Some(ring) = ring() else { return };
    let Some(host) = crate::host::host() else { return };
    let Some(mut r) = resolver(&host.device) else {
        tracing::warn!("pass times: no list to resolve the stamps with");
        return;
    };
    // The stamps each pair had at the last read: a pair not stamped again
    // since keeps them and is not counted twice.
    let mut last = vec![(0u64, 0u64); PAIRS as usize];
    let mut total: HashMap<u64, (u64, u64)> = HashMap::new();
    let mut all = 0u64;
    let mut since = std::time::Instant::now();
    let mut stamped_before = ring.next.load(Ordering::Relaxed);
    let mut failed = 0u32;
    loop {
        std::thread::sleep(READ);
        if !resolve_all(ring, &mut r, host.queue()) {
            failed += 1;
            continue;
        }
        for pair in 0..PAIRS as usize {
            let key = ring.keys[pair].load(Ordering::Relaxed);
            if key == 0 {
                continue;
            }
            // SAFETY: within the mapping; the resolve above has run.
            let (a, b) = unsafe { (ring.data.add(pair * 2).read_volatile(), ring.data.add(pair * 2 + 1).read_volatile()) };
            if a == 0 || b == 0 || b < a || last[pair] == (a, b) {
                continue;
            }
            last[pair] = (a, b);
            // Longer than a second: stamps of two different uses of the pair.
            if b - a > ring.frequency {
                continue;
            }
            let t = total.entry(key).or_default();
            t.0 += b - a;
            t.1 += 1;
            all += b - a;
        }
        let span = since.elapsed();
        if span < EVERY {
            continue;
        }
        since = std::time::Instant::now();
        let secs = span.as_secs_f64();
        let stamped_now = ring.next.load(Ordering::Relaxed);
        let stamped = stamped_now.wrapping_sub(stamped_before);
        stamped_before = stamped_now;
        let ms = |ticks: u64| ticks as f64 * 1000.0 / ring.frequency as f64 / secs;
        let mut top: Vec<_> = std::mem::take(&mut total).into_iter().collect();
        top.sort_by(|a, b| b.1.0.cmp(&a.1.0));
        let calls: u64 = top.iter().map(|t| t.1.1).sum();
        let names = ring.names.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!(
            "pass times: {:.0} ms of the card's time a second over {:.0} draws and dispatches a second measured, of {:.0} stamped (overlap counted twice); resolves failed {}",
            ms(all),
            calls as f64 / secs,
            f64::from(stamped) / secs,
            failed
        );
        all = 0;
        for (key, (ticks, calls)) in top.into_iter().take(20) {
            let name = names.get(&key).map_or("?", String::as_str);
            tracing::info!("pass times: {:6.1} ms a second, {:6.0} calls a second: {}", ms(ticks), calls as f64 / secs, name);
        }
    }
}
