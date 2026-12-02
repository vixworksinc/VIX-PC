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

/// After it: the second stamp, and the pair resolved into its place.
pub(crate) fn end(list: &ID3D12GraphicsCommandList, pair: Option<u32>) {
    let (Some(pair), Some(ring)) = (pair, ring()) else {
        return;
    };
    // SAFETY: an open list; the queries are in the heap and the readback
    // buffer (always in the copy-destination state) has their place.
    unsafe {
        list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, pair * 2 + 1);
        list.ResolveQueryData(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, pair * 2, 2, &ring.back, u64::from(pair) * 16);
    }
}

fn sweeper() {
    const EVERY: std::time::Duration = std::time::Duration::from_secs(5);
    let Some(ring) = ring() else { return };
    loop {
        std::thread::sleep(EVERY);
        let mut total: HashMap<u64, (u64, u64)> = HashMap::new();
        let mut all = 0u64;
        // Why pairs were not counted, for the line below when none were.
        let (mut keyed, mut first_zero, mut second_zero, mut backwards) = (0u32, 0u32, 0u32, 0u32);
        for pair in 0..PAIRS as usize {
            let key = ring.keys[pair].load(Ordering::Relaxed);
            if key == 0 {
                continue;
            }
            keyed += 1;
            // SAFETY: within the mapping; the card writes these words.
            let (a, b) = unsafe { (ring.data.add(pair * 2).read_volatile(), ring.data.add(pair * 2 + 1).read_volatile()) };
            if a == 0 || b == 0 || b < a {
                first_zero += u32::from(a == 0);
                second_zero += u32::from(b == 0);
                backwards += u32::from(a != 0 && b != 0 && b < a);
                continue;
            }
            let t = total.entry(key).or_default();
            t.0 += b - a;
            t.1 += 1;
            all += b - a;
            // SAFETY: as above; cleared for the next sweep.
            unsafe {
                ring.data.add(pair * 2).write_volatile(0);
                ring.data.add(pair * 2 + 1).write_volatile(0);
            }
            ring.keys[pair].store(0, Ordering::Relaxed);
        }
        if total.is_empty() {
            tracing::info!(
                stamped = ring.next.load(Ordering::Relaxed),
                keyed,
                first_zero,
                second_zero,
                backwards,
                "pass times: no pair came back from the card in these 5 s"
            );
            continue;
        }
        let ms = |ticks: u64| ticks as f64 * 1000.0 / ring.frequency as f64 / EVERY.as_secs_f64();
        let mut top: Vec<_> = total.into_iter().collect();
        top.sort_by(|a, b| b.1.0.cmp(&a.1.0));
        let names = ring.names.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!("pass times: {:.0} ms of the card's time a second over all draws and dispatches measured (overlap counted twice)", ms(all));
        for (key, (ticks, calls)) in top.into_iter().take(15) {
            let name = names.get(&key).map_or("?", String::as_str);
            tracing::info!(
                "pass times: {:6.1} ms a second, {:6.0} calls a second: {}",
                ms(ticks),
                calls as f64 / EVERY.as_secs_f64(),
                name
            );
        }
    }
}
