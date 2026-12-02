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

/// Whether a pipeline with these shaders is left out now.
pub(crate) fn left_out(shaders: &[std::sync::Arc<crate::pipeline::Shader>]) -> bool {
    let hashes = hashes();
    if hashes.is_empty() {
        return false;
    }
    poll();
    SKIPPING.load(Ordering::Relaxed) && shaders.iter().any(|s| hashes.contains(&s.hash))
}
