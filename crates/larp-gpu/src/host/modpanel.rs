//! The F8 mod menu's panel and FPS box, drawn over the presented frame.
//!
//! Ported from Leonida-Buns-Menu's `crates/victory-gpu/src/host/modpanel.rs`
//! (GPL-3.0-or-later); see `crates/victory-mods/NOTICE.md`. Changed for
//! Broadside: F8 alone opens it (F1 stays Broadside's settings menu; Shift+F8
//! is the soft flush), the controller comes through `crate::mods::pad` (the
//! merged pad, DualSense included) instead of XInput here, the swap chain may
//! be 8-bit, 10-bit (SDR or HDR10) or FP16, and buffers are sized in steps
//! so moving between pages does not make new ones.
//!
//! Where the bytes are: the menu is painted on the CPU into a `Vec` only when
//! what it shows changed (a key, a readout, or the border's few repaints a
//! second while it is open), written once into an upload buffer (three in
//! turn, so one the card may still read is never rewritten), copied once to
//! a buffer on the card, and from there into the back buffer's corner each
//! frame. Closed, with the FPS box off, it costs a few key reads a frame.

use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, POINT, RECT as WRECT, SIZE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetCursorPos, GetForegroundWindow};
use windows::core::PCWSTR;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use super::modart::{self, Palette};
use super::{Host, transition};
use vix_mods::keys::Key;
use vix_mods::menu::{self, Kind, Line};

/// Upload buffers rotated through, so one still being read is never rewritten.
const SLOTS: usize = 3;

const VK_SHIFT: i32 = 0x10;
const VK_F8: i32 = 0x77;

/// The keys the panel reads. F8 opens and closes it (not with Shift: that is
/// the soft flush, `panel.rs`); the rest only while it is open.
const KEYS: [(i32, Key); 9] = [
    (VK_F8, Key::F8),
    (0x26, Key::Up),
    (0x28, Key::Down),
    (0x25, Key::Left),
    (0x27, Key::Right),
    (0x0D, Key::Enter),
    (0x1B, Key::Esc),
    (0x08, Key::Delete),
    (0x2E, Key::Delete),
];

fn down(vk: i32) -> bool {
    // SAFETY: a plain query of the key state.
    unsafe { GetAsyncKeyState(vk) < 0 }
}

/// Whether one of our windows is in front, so a key or click meant for
/// another program is not taken for one on the menu.
fn ours_in_front() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut process = 0;
    // SAFETY: plain queries; room for the answer.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process)) };
    process == std::process::id()
}

/// Key edges since the last frame, handed to the menu.
fn poll_keys(was: &mut [bool; KEYS.len()]) {
    let front = ours_in_front();
    let shift = down(VK_SHIFT);
    // While F1 is up it has the keyboard; the mod menu waits.
    let f1 = crate::overlay::middle_shown();
    let open_before = menu::visible();
    let mut any_held = false;
    for (index, (vk, key)) in KEYS.iter().enumerate() {
        let now = down(*vk);
        if now && !was[index] && front && !f1 && !(*key == Key::F8 && shift) {
            menu::key(*key);
        }
        any_held |= now;
        was[index] = now;
    }
    let open = crate::mods::mirror_open();
    // Closed while a key was still held: keep it from the title until let go.
    let held = crate::mods::KEYS_HELD.load(Ordering::Relaxed);
    let hold = (open_before && !open && any_held) || (held && any_held);
    crate::mods::KEYS_HELD.store(hold, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// The mouse: drag the box, click a row, hover to point, right click to go back.

static BOX_X: AtomicI32 = AtomicI32::new(i32::MIN);
static BOX_Y: AtomicI32 = AtomicI32::new(i32::MIN);
const HOME: (i32, i32) = (60, 60);
/// How far the cursor may move and still count as a click, in surface pixels.
const CLICK_SLOP: i32 = 4;

struct Press {
    origin: (i32, i32),
    last: (i32, i32),
    moved: bool,
}

fn box_path() -> std::path::PathBuf {
    menu::root_dir().join("panel.pos")
}

fn saved_box() -> Option<(i32, i32)> {
    let (x, y) = (BOX_X.load(Ordering::Relaxed), BOX_Y.load(Ordering::Relaxed));
    (x != i32::MIN && y != i32::MIN).then_some((x, y))
}

fn set_box((x, y): (i32, i32)) {
    BOX_X.store(x, Ordering::Relaxed);
    BOX_Y.store(y, Ordering::Relaxed);
}

fn load_box() {
    let parsed = std::fs::read_to_string(box_path()).ok().and_then(|text| {
        let mut parts = text.split_whitespace();
        Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
    });
    set_box(parsed.unwrap_or(HOME));
}

fn save_box() {
    if let Some((x, y)) = saved_box() {
        let path = box_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format!("{x} {y}"));
    }
}

/// The cursor in the swap chain's pixels: through the client rectangle,
/// which absorbs window borders, DPI scaling and a window off the corner.
fn cursor_in_surface(screen_w: u32, screen_h: u32) -> Option<(i32, i32)> {
    let mut cursor = POINT::default();
    // SAFETY: plain queries into our own structures.
    unsafe {
        GetCursorPos(&mut cursor).ok()?;
        let window = GetForegroundWindow();
        let mut origin = POINT::default();
        let mut client = WRECT::default();
        if ClientToScreen(window, &mut origin).as_bool() && GetClientRect(window, &mut client).is_ok() {
            let cw = (client.right - client.left).max(1) as f32;
            let ch = (client.bottom - client.top).max(1) as f32;
            cursor.x = ((cursor.x - origin.x) as f32 * screen_w.max(1) as f32 / cw) as i32;
            cursor.y = ((cursor.y - origin.y) as f32 * screen_h.max(1) as f32 / ch) as i32;
        }
    }
    Some((cursor.x, cursor.y))
}

/// What the mouse did to the box this frame.
#[derive(Default)]
struct Mouse {
    /// A finished click, in the box's own pixels.
    click: Option<(i32, i32)>,
    /// The cursor over the box, when it moved since the last frame.
    hover: Option<(i32, i32)>,
    /// The right button went down: back one page.
    back: bool,
}

struct MouseState {
    press: Option<Press>,
    hover: Option<(i32, i32)>,
    right: bool,
}

impl MouseState {
    const fn new() -> MouseState {
        MouseState { press: None, hover: None, right: false }
    }

    /// Drags the box while the left button is held over it; a press that does
    /// not move is a click. The cursor is read from the system: this runs
    /// inside the present, where no window messages arrive.
    fn read(&mut self, at: (i32, i32), size: (u32, u32), screen: (u32, u32)) -> Mouse {
        let mut out = Mouse::default();
        let right = down(0x02);
        let front = ours_in_front();
        out.back = right && !self.right && front;
        self.right = right;
        let Some((cx, cy)) = cursor_in_surface(screen.0, screen.1).filter(|_| front) else {
            self.press = None;
            return out;
        };
        let (bw, bh) = (size.0 as i32, size.1 as i32);
        let inside = cx >= at.0 && cx < at.0 + bw && cy >= at.1 && cy < at.1 + bh;
        let local = (cx - at.0, cy - at.1);
        if inside && self.hover != Some(local) {
            out.hover = Some(local);
        }
        self.hover = inside.then_some(local);
        if down(0x01) {
            match self.press.as_mut() {
                None if inside => {
                    self.press = Some(Press { origin: (cx, cy), last: (cx, cy), moved: false });
                }
                None => {}
                Some(press) => {
                    if !press.moved
                        && (cx - press.origin.0).abs() + (cy - press.origin.1).abs() > CLICK_SLOP
                    {
                        press.moved = true;
                    }
                    if press.moved {
                        let (bx, by) = saved_box().unwrap_or(HOME);
                        set_box((
                            (bx + cx - press.last.0).clamp(0, (screen.0 as i32 - bw).max(0)),
                            (by + cy - press.last.1).clamp(0, (screen.1 as i32 - bh).max(0)),
                        ));
                    }
                    press.last = (cx, cy);
                }
            }
        } else if let Some(press) = self.press.take() {
            if press.moved {
                save_box();
            } else {
                out.click = Some((press.origin.0 - at.0, press.origin.1 - at.1));
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Type

fn colourref(rgb: [u8; 3]) -> COLORREF {
    COLORREF(u32::from(rgb[0]) | (u32::from(rgb[1]) << 8) | (u32::from(rgb[2]) << 16))
}

/// GDI type into the RGBA picture: the left column, the right-aligned
/// values, and the title in the header band (`title`: its text and height).
fn gdi_rows(
    picture: &mut [u8],
    w: u32,
    h: u32,
    rows: &[modart::Row],
    lay: &modart::Layout,
    pal: &Palette,
    title: Option<(&str, i32)>,
    motion: Option<&modart::Motion>,
) {
    let count = (w * h) as usize;
    // SAFETY: a private memory DC and a DIB of our own, every handle checked
    // and released; the DIB is `w * h` pixels, as the picture is.
    unsafe {
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            && !bits.is_null()
        {
            let target = std::slice::from_raw_parts_mut(bits.cast::<u8>(), count * 4);
            for (to, from) in target.chunks_exact_mut(4).zip(picture.chunks_exact(4)) {
                to.copy_from_slice(&[from[2], from[1], from[0], 255]);
            }
            let previous = SelectObject(dc, dib.into());
            let face: Vec<u16> = format!("{}\0", menu::font_face()).encode_utf16().collect();
            let make_face = |height: i32, weight: i32, face: &[u16]| {
                CreateFontW(
                    -height,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_TT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    u32::from(DEFAULT_PITCH.0) | u32::from(FF_DONTCARE.0),
                    PCWSTR(face.as_ptr()),
                )
            };
            let make_font = |height: i32| make_face(height, 600, &face);
            SetBkMode(dc, TRANSPARENT);
            if let Some((text, band)) = title.filter(|(_, band)| *band > 8) {
                let (title_face, weight) = menu::title_font();
                let title_face: Vec<u16> = format!("{title_face}\0").encode_utf16().collect();
                let font = make_face(band * 7 / 10, weight, &title_face);
                let old = SelectObject(dc, font.into());
                // Wide tracking: the letters stand apart, like a logo.
                let _ = SetTextCharacterExtra(dc, (band / 12).max(1));
                let wide: Vec<u16> = text.encode_utf16().collect();
                let mut extent = SIZE::default();
                let _ = GetTextExtentPoint32W(dc, &wide, &mut extent);
                let ty = (band - extent.cy) / 2;
                if motion.is_some() {
                    // A neon edge: a dark drop shadow below-right, the accent just above-left.
                    let d = (band / 20).max(1);
                    SetTextColor(dc, colourref(modart::mix(pal.ink, [0, 0, 0], 0.6)));
                    let _ = TextOutW(dc, lay.left + d, ty + d, &wide);
                    SetTextColor(dc, colourref(pal.rule.1));
                    let _ = TextOutW(dc, lay.left - 1, ty - 1, &wide);
                }
                SetTextColor(dc, colourref(pal.title));
                let _ = TextOutW(dc, lay.left, ty, &wide);
                let _ = SetTextCharacterExtra(dc, 0);
                SelectObject(dc, old);
                let _ = DeleteObject(font.into());
                if motion.is_some() {
                    let small = make_font((band * 3 / 10).max(6));
                    let old = SelectObject(dc, small.into());
                    let tag: Vec<u16> = "VIX LABS".encode_utf16().collect();
                    let mut ext = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &tag, &mut ext);
                    SetTextColor(dc, colourref(pal.rule.1));
                    let _ = TextOutW(dc, w as i32 - lay.pad - ext.cx, (band - ext.cy) / 2, &tag);
                    SelectObject(dc, old);
                    let _ = DeleteObject(small.into());
                }
            }
            let font = make_font(lay.line_h * 3 / 4);
            let old = SelectObject(dc, font.into());
            let right_x = w as i32 - lay.pad;
            for (i, row) in rows.iter().enumerate() {
                let y = lay.text_top + i as i32 * lay.line_h;
                // The entrance: each row slides in from the left and fades up, a moment
                // after the one above it.
                let (dx, fade) = match motion {
                    Some(m) => {
                        let p = m.entrance(i);
                        (((1.0 - p) * lay.line_h as f32 * 1.6) as i32, p)
                    }
                    None => (0, 1.0),
                };
                if fade <= 0.02 {
                    continue;
                }
                let ink = |rgb: [u8; 3]| colourref(modart::mix(pal.ink, rgb, fade));
                if !row.text.is_empty() {
                    let wide: Vec<u16> = row.text.encode_utf16().collect();
                    SetTextColor(dc, ink(modart::left_colour(pal, row.kind)));
                    let _ = TextOutW(dc, lay.left + dx, y, &wide);
                }
                // Toggles show a switch (painted with the chrome), not the words.
                let switch = motion.is_some() && (row.right == "ON" || row.right == "OFF");
                if !row.right.is_empty() && !switch {
                    let wide: Vec<u16> = row.right.encode_utf16().collect();
                    let mut extent = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &wide, &mut extent);
                    SetTextColor(dc, ink(modart::right_colour(pal, row.kind)));
                    let _ = TextOutW(dc, right_x - extent.cx + dx, y, &wide);
                }
            }
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            for (to, from) in picture.chunks_exact_mut(4).zip(target.chunks_exact(4)) {
                to.copy_from_slice(&[from[2], from[1], from[0], 255]);
            }
            SelectObject(dc, previous);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(dc);
    }
}

// ---------------------------------------------------------------------------
// Pixels of the swap chain's format

/// How a swap chain's pixels are written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Encoding {
    Rgba8,
    Bgra8,
    /// 10-bit, written as SDR codes (this build has no HDR10 output; its own
    /// panel writes 10-bit chains the same way).
    Rgb10,
    /// scRGB halves, linear, 1.0 = SDR white.
    Half,
}

impl Encoding {
    fn of(format: DXGI_FORMAT) -> Option<Encoding> {
        Some(match format {
            DXGI_FORMAT_R8G8B8A8_UNORM => Encoding::Rgba8,
            DXGI_FORMAT_B8G8R8A8_UNORM => Encoding::Bgra8,
            DXGI_FORMAT_R10G10B10A2_UNORM => Encoding::Rgb10,
            DXGI_FORMAT_R16G16B16A16_FLOAT => Encoding::Half,
            _ => return None,
        })
    }

    fn bytes(self) -> u32 {
        if self == Encoding::Half { 8 } else { 4 }
    }
}

fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// A float in 0..=1 (and a little over) as a half; values too small for a
/// normal half are 0 (darker than any 8-bit step).
fn half(v: f32) -> u16 {
    if v.is_nan() || v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    if exp <= 0 {
        return 0;
    }
    if exp >= 31 {
        return 0x7BFF;
    }
    ((exp as u16) << 10) | ((bits >> 13) & 0x3FF) as u16
}

/// The RGBA picture (`w` by `h`) in the swap chain's format, rows `pitch`
/// bytes apart, written straight into `out` (an upload buffer's bytes).
fn encode(picture: &[u8], w: u32, pitch: u32, encoding: Encoding, out: &mut [u8]) {
    let w = w as usize;
    match encoding {
        Encoding::Rgba8 | Encoding::Bgra8 => {
            let order = if encoding == Encoding::Rgba8 { [0, 1, 2] } else { [2, 1, 0] };
            for (src, dst) in picture.chunks_exact(w * 4).zip(out.chunks_mut(pitch as usize)) {
                for (p, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    d.copy_from_slice(&[p[order[0]], p[order[1]], p[order[2]], 255]);
                }
            }
        }
        Encoding::Rgb10 => {
            let lut: Vec<u32> = (0..=255u32).map(|v| (v * 1023 + 127) / 255).collect();
            for (src, dst) in picture.chunks_exact(w * 4).zip(out.chunks_mut(pitch as usize)) {
                for (p, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    let word = lut[usize::from(p[0])]
                        | lut[usize::from(p[1])] << 10
                        | lut[usize::from(p[2])] << 20
                        | 3 << 30;
                    d.copy_from_slice(&word.to_le_bytes());
                }
            }
        }
        Encoding::Half => {
            let lut: Vec<[u8; 2]> =
                (0..=255u32).map(|v| half(srgb_to_linear(v as f32 / 255.0)).to_le_bytes()).collect();
            let one = half(1.0).to_le_bytes();
            for (src, dst) in picture.chunks_exact(w * 4).zip(out.chunks_mut(pitch as usize)) {
                for (p, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(8)) {
                    let (r, g, b) = (lut[usize::from(p[0])], lut[usize::from(p[1])], lut[usize::from(p[2])]);
                    d.copy_from_slice(&[r[0], r[1], g[0], g[1], b[0], b[1], one[0], one[1]]);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Buffers

/// One picture's buffers, sized in steps: a box that grows or shrinks a
/// little reuses them. D3D12 does not defer a release until the card is done,
/// so a replaced surface is never released (as the F1 menu's buffers are not).
struct Surface {
    uploads: Vec<(ID3D12Resource, *mut u8)>,
    card: ID3D12Resource,
    turn: usize,
    fresh: bool,
    used: bool,
    pitch: u32,
    /// What the buffers hold room for.
    room: (u32, u32),
    format: DXGI_FORMAT,
    encoding: Encoding,
}

// SAFETY: free-threaded resources, written only on the present thread.
unsafe impl Send for Surface {}

impl Surface {
    fn new(host: &Host, room: (u32, u32), format: DXGI_FORMAT, encoding: Encoding) -> Option<Surface> {
        let pitch = (room.0 * encoding.bytes()).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(room.1);
        let uploads = (0..SLOTS).map(|_| host.upload_buffer(crate::hostmem::Pool::Upload, u64::from(bytes))).collect::<Option<Vec<_>>>()?;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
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
        let mut card: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a buffer.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut card)
                .ok()?;
        }
        Some(Surface {
            uploads,
            card: card?,
            turn: 0,
            fresh: false,
            used: false,
            pitch,
            room,
            format,
            encoding,
        })
    }

    /// A surface for a `size` box: this one if it has room, else a new one
    /// with room in steps of 64 by 64 (the old one is let go of, unreleased).
    fn fit(
        slot: &mut Option<Surface>,
        host: &Host,
        size: (u32, u32),
        format: DXGI_FORMAT,
        encoding: Encoding,
    ) -> bool {
        let fits = slot.as_ref().is_some_and(|s| {
            s.format == format && s.encoding == encoding && s.room.0 >= size.0 && s.room.1 >= size.1
        });
        if fits {
            return false;
        }
        std::mem::forget(slot.take());
        let room = (size.0.next_multiple_of(64), size.1.next_multiple_of(64));
        *slot = Surface::new(host, room, format, encoding);
        if slot.is_none() {
            tracing::warn!(?room, "mod menu: no buffers for the panel");
        }
        true
    }

    /// Writes the RGBA picture (`w` by `h`) into the next upload buffer.
    fn write(&mut self, picture: &[u8], w: u32, h: u32) {
        self.turn = (self.turn + 1) % SLOTS;
        let (_, at) = self.uploads[self.turn];
        let len = self.pitch as usize * h as usize;
        // SAFETY: an upload buffer of `pitch * room.1` bytes, and `h <= room.1`.
        let out = unsafe { std::slice::from_raw_parts_mut(at, len) };
        encode(picture, w, self.pitch, self.encoding, out);
        self.fresh = true;
    }

    /// Copies the `size` box onto `back` at `at`, clipped to the screen. `ui`:
    /// `back` is a frame-generation UI plane, read by the generator
    /// (`compose::UI_READ`) except while this copy writes it.
    fn copy(&mut self, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource, at: (i32, i32), size: (u32, u32), screen: (u32, u32), ui: bool) {
        if at.0 < 0 || at.1 < 0 || at.0 >= screen.0 as i32 || at.1 >= screen.1 as i32 {
            return;
        }
        let at = (at.0 as u32, at.1 as u32);
        let w = size.0.min(screen.0 - at.0).min(self.room.0);
        let h = size.1.min(screen.1 - at.1).min(self.room.1);
        if w == 0 || h == 0 {
            return;
        }
        // SAFETY: an open list and live resources; the box lies within both.
        unsafe {
            if std::mem::take(&mut self.fresh) {
                if std::mem::replace(&mut self.used, true) {
                    list.ResourceBarrier(&[transition(&self.card, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST)]);
                }
                list.CopyResource(&self.card, &self.uploads[self.turn].0);
                list.ResourceBarrier(&[transition(&self.card, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            }
            if ui {
                list.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_DEST)]);
            }
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&self.card),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: self.format,
                            Width: self.room.0,
                            Height: self.room.1,
                            Depth: 1,
                            RowPitch: self.pitch,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let part = D3D12_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
            list.CopyTextureRegion(&to, at.0, at.1, 0, &from, Some(&part));
            if ui {
                list.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_DEST)]);
            }
        }
    }
}

/// Where a panel lands: the back buffer in its format, or a frame-generation
/// UI plane (`compose::UI_FORMAT`), so generated frames show it too.
fn target<'a>(back: &'a ID3D12Resource, format: DXGI_FORMAT, ui: Option<&'a ID3D12Resource>) -> (&'a ID3D12Resource, DXGI_FORMAT, bool) {
    match ui {
        Some(ui) => (ui, format, false),
        None => (back, format, false),
    }
}

// ---------------------------------------------------------------------------
// The panel

pub(super) struct ModPanel {
    surface: Option<Surface>,
    /// What the buffers show now, so an unchanged panel is not painted again.
    painted: Option<String>,
    /// The size of the picture in the buffers.
    painted_size: (u32, u32),
    keys: [bool; KEYS.len()],
    mouse: MouseState,
    /// The stats switch as last applied, so a change on either side (F3 or
    /// the Diagnostics row) wins over the other.
    stats: Option<bool>,
    readouts_at: Option<Instant>,
    size_seen: (u32, u32),
}

impl ModPanel {
    pub(super) fn new() -> ModPanel {
        crate::mods::install();
        ModPanel {
            surface: None,
            painted: None,
            painted_size: (0, 0),
            keys: [false; KEYS.len()],
            mouse: MouseState::new(),
            stats: None,
            readouts_at: None,
            size_seen: (0, 0),
        }
    }

    /// Reads the keys, and draws the panel over `back` when it is open.
    pub(super) fn draw(&mut self, host: &Host, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource, (width, height): (u32, u32), format: DXGI_FORMAT, ui: Option<&ID3D12Resource>) {
        let (back, format, ui_plane) = target(back, format, ui);
        if !crate::mods::enabled() {
            return;
        }
        poll_keys(&mut self.keys);
        // F1 opened over it: F1 has the keys now, so the panel steps aside.
        if crate::overlay::middle_shown() && menu::visible() {
            menu::set_visible(false);
            crate::mods::mirror_open();
        }
        if !menu::visible() || width == 0 || height == 0 {
            return;
        }
        if menu::take_action("box.reset") {
            set_box(HOME);
            save_box();
        }
        self.readouts((width, height));
        let Some(encoding) = Encoding::of(format) else {
            return;
        };
        let lines = menu::lines();
        if lines.is_empty() {
            return;
        }
        // The base size: 378 units wide, a unit being a thousandth of the screen's height
        // (1.44 at 1440p: 544 px wide; upstream's was a whole 540th, 756 px at 1440p, which
        // took too much of the picture), times Menu scale.
        let base = (height as f32 / 1000.0).max(0.75);
        let factor = match menu::choice("render.scale") {
            Some("0.5x") => 0.5,
            Some("0.75x") => 0.75,
            Some("1.25x") => 1.25,
            Some("1.5x") => 1.5,
            Some("2x") => 2.0,
            _ => 1.0,
        };
        let unit = base * factor;
        let panel_w = ((378.0 * unit * menu::width_factor().clamp(0.5, 2.0)).round() as u32)
            .clamp(64, width.max(64));
        let lay = modart::layout(panel_w, &lines, unit);
        let panel_h = (lay.panel_h.max(1) as u32).min(height.saturating_sub(24).max(1));
        if Surface::fit(&mut self.surface, host, (panel_w, panel_h), format, encoding) {
            self.painted = None;
        }

        if saved_box().is_none() {
            load_box();
        }
        if let Some((x, y)) = saved_box()
            && (x >= width as i32 || y >= height as i32 || x + panel_w as i32 <= 0 || y + panel_h as i32 <= 0)
        {
            set_box(HOME);
        }
        let saved = saved_box().unwrap_or(HOME);
        let at = match menu::choice("menu.pos.x") {
            Some("left") => (16, saved.1),
            Some("center") => (((width as i32 - panel_w as i32) / 2).max(0), saved.1),
            Some("right") => ((width as i32 - panel_w as i32 - 16).max(0), saved.1),
            _ => saved,
        };
        let at = match menu::choice("menu.pos.y") {
            Some("top") => (at.0, 16),
            Some("middle") => (at.0, ((height as i32 - panel_h as i32) / 2).max(0)),
            Some("bottom") => (at.0, (height as i32 - panel_h as i32 - 16).max(0)),
            _ => at,
        };

        // A click lands on the row under it and does what Enter would; a mouse
        // that moved points at the row it is over. Line 0 is the breadcrumb.
        let mouse = self.mouse.read(at, (panel_w, panel_h), (width, height));
        let rows = modart::wrap(&lines, lay.columns);
        let entry_at = |y: i32| -> Option<usize> {
            if y < lay.text_top {
                return None;
            }
            let row = ((y - lay.text_top) / lay.line_h.max(1)) as usize;
            // The line's own entry: a long page shows a window of its entries.
            rows.get(row).and_then(|row| lines.get(row.line)).and_then(|line| line.entry)
        };
        let mut touched = false;
        if let Some((_, y)) = mouse.click
            && let Some(entry) = entry_at(y)
        {
            touched |= menu::click(entry);
        }
        if let Some((_, y)) = mouse.hover
            && let Some(entry) = entry_at(y)
        {
            touched |= menu::point_at(entry);
        }
        if mouse.back {
            menu::key(Key::Esc);
            touched = true;
        }
        if touched {
            crate::mods::mirror_open();
        }

        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        // The page changed under the mouse: this frame shows the last picture,
        // the next one paints the new page.
        if touched && self.painted.is_some() {
            surface.copy(list, back, at, self.painted_size, (width, height), ui_plane);
            return;
        }
        // Repainted when what it shows changes, and a few times a second while
        // the border or the particles move.
        let mut key = String::with_capacity(512);
        for line in &lines {
            key.push_str(&line.text);
            key.push('\u{1}');
            key.push_str(&line.right);
            key.push('\u{2}');
        }
        let target = rows
            .iter()
            .position(|row| row.kind == Kind::Selected)
            .map(|i| (lay.text_top + i as i32 * lay.line_h) as f32);
        let motion = modart::step_motion(lines.first().map_or("", |l| l.text.as_str()), target);
        // While something glides or slides in, about 60 paints a second; at rest the
        // light sweep and the pulse only need 15. Nothing moves when Animations is off.
        let tick = if motion.busy {
            (modart::seconds() * 60.0) as u64
        } else if modart::animated() {
            (modart::seconds() * 15.0) as u64
        } else {
            0
        };
        key.push_str(&format!("{panel_w}x{panel_h}/{tick}/{:?}", menu::choice("menu.theme")));
        if self.painted.as_deref() != Some(key.as_str()) {
            let pal = modart::palette();
            let mut picture = modart::rasterise_chrome(panel_w, panel_h, &lines, &lay, &pal, &motion);
            let band = lay.header_h.max(0) as usize;
            modart::draw_particles(&mut picture, panel_w as usize, panel_h as usize, band, &pal);
            modart::draw_border(&mut picture, panel_w as usize, panel_h as usize, &pal);
            gdi_rows(&mut picture, panel_w, panel_h, &rows, &lay, &pal, Some((menu::TITLE, lay.header_h)), Some(&motion));
            surface.write(&picture, panel_w, panel_h);
            self.painted = Some(key);
            self.painted_size = (panel_w, panel_h);
        }
        surface.copy(list, back, at, self.painted_size, (width, height), ui_plane);
    }

    /// The Diagnostics page's numbers that come from the host, and the stats
    /// switch kept in step with F3. Only while the panel is open.
    fn readouts(&mut self, size: (u32, u32)) {
        if self.size_seen != size {
            self.size_seen = size;
            menu::set_readout("frame.size", format!("{}x{}", size.0, size.1));
        }
        self.stats = Some(menu::toggle("render.stats"));
        if self.readouts_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            self.readouts_at = Some(Instant::now());
            let (resident, committed) = process_memory();
            let gb = |b: u64| b as f64 / f64::from(1u32 << 30);
            menu::set_readout("diag.memory", format!("{:.2} / {:.2} GB", gb(resident), gb(committed)));
        }
    }
}

// ---------------------------------------------------------------------------
// The FPS box and notifications

/// The FPS box (Overlay > FPS box, off by default) and the notifications a
/// feature sends (`vix_mods::menu::notify`). Its own buffers.
pub(super) struct HudPanel {
    surface: Option<Surface>,
    painted: Option<String>,
    history: Vec<f32>,
    frames: u32,
    since: Instant,
    seq: u64,
}

impl HudPanel {
    pub(super) fn new() -> HudPanel {
        HudPanel {
            surface: None,
            painted: None,
            history: Vec::new(),
            frames: 0,
            since: Instant::now(),
            seq: 0,
        }
    }

    pub(super) fn draw(&mut self, host: &Host, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource, (width, height): (u32, u32), format: DXGI_FORMAT, ui: Option<&ID3D12Resource>) {
        let (back, format, ui_plane) = target(back, format, ui);
        if !crate::mods::enabled() {
            return;
        }
        // The menu's own notifications, then the game features' (god mode, no-clip, ...).
        let toast = menu::toast().or_else(vix_mods::pedpool::toast);
        let fps_on = menu::toggle("overlay.fps");
        // A notification is drawn over everything; the FPS box only while the
        // panel is closed and the box is switched on.
        if toast.is_none() && (menu::visible() || !fps_on) {
            self.frames = 0;
            self.since = Instant::now();
            return;
        }
        let Some(encoding) = Encoding::of(format) else {
            return;
        };
        self.frames += 1;
        let elapsed = self.since.elapsed();
        if elapsed >= Duration::from_millis(200) {
            self.history.push(self.frames as f32 / elapsed.as_secs_f32().max(0.001));
            self.frames = 0;
            self.since = Instant::now();
            // Ten seconds of it, five samples a second.
            if self.history.len() > 50 {
                self.history.remove(0);
            }
            self.seq += 1;
        }
        let fps = self.history.last().copied().unwrap_or(0.0);
        if fps <= 0.0 && toast.is_none() {
            return;
        }
        let scale = if toast.is_some() {
            match menu::choice("overlay.toast.scale") {
                Some("small") => 2,
                Some("large") => 4,
                _ => 3,
            }
        } else {
            match menu::choice("overlay.size") {
                Some("small") => 2,
                Some("large") => 4,
                Some("extra large") => 6,
                _ => 3,
            }
        };
        let lines = match &toast {
            Some(text) => vec![Line::left(text.clone(), Kind::Title)],
            None => {
                let mut lines = vec![Line::left(format!("{fps:.0} FPS"), Kind::Title)];
                if menu::toggle("overlay.frame") {
                    let low = self.history.iter().copied().fold(f32::MAX, f32::min);
                    let average = self.history.iter().sum::<f32>() / self.history.len().max(1) as f32;
                    lines.push(Line::left(format!("FRAME {:.1} MS", 1000.0 / fps), Kind::Note));
                    lines.push(Line::left(format!("AVG {average:.0}  MIN {low:.0}"), Kind::Note));
                }
                lines
            }
        };
        let lay = if toast.is_some() { modart::toast_layout(&lines, scale) } else { modart::hud_layout(&lines, scale) };
        let (w, h) = (lay.panel_w.max(1) as u32, lay.panel_h.max(1) as u32);
        if Surface::fit(&mut self.surface, host, (w, h), format, encoding) {
            self.painted = None;
        }
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let key = format!("{w}x{h}/{}/{toast:?}/{}", self.seq, lines.len());
        if self.painted.as_deref() != Some(key.as_str()) {
            let pal = modart::palette();
            let mut picture = if toast.is_some() {
                modart::rasterise_toast(w, h, lay.scale, &pal)
            } else {
                modart::rasterise_hud(w, h, &self.history, lines.len(), lay.scale, &pal)
            };
            let rows: Vec<modart::Row> = lines
                .iter()
                .map(|line| modart::Row { line: 0, text: line.text.clone(), right: String::new(), kind: line.kind })
                .collect();
            gdi_rows(&mut picture, w, h, &rows, &lay, &pal, None, None);
            surface.write(&picture, w, h);
            self.painted = Some(key);
        }
        let margin = 18;
        let (x, y) = if toast.is_some() {
            ((width as i32 - w as i32) / 2, margin)
        } else {
            match menu::choice("overlay.corner") {
                Some("top left") => (margin, margin),
                Some("bottom left") => (margin, height as i32 - h as i32 - margin),
                Some("bottom right") => (width as i32 - w as i32 - margin, height as i32 - h as i32 - margin),
                _ => (width as i32 - w as i32 - margin, margin),
            }
        };
        surface.copy(list, back, (x.max(0), y.max(0)), (w, h), (width, height), ui_plane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_of_zero_half_and_one() {
        assert_eq!(half(0.0), 0);
        assert_eq!(half(1.0), 0x3C00);
        assert_eq!(half(0.5), 0x3800);
        assert_eq!(half(f32::NAN), 0);
    }

    #[test]
    fn eight_bit_pixels_follow_the_channel_order() {
        let picture = [10u8, 20, 30, 77, 40, 50, 60, 0];
        let mut out = vec![0u8; 256];
        encode(&picture, 2, 256, Encoding::Bgra8, &mut out);
        assert_eq!(&out[..8], &[30, 20, 10, 255, 60, 50, 40, 255]);
        encode(&picture, 2, 256, Encoding::Rgba8, &mut out);
        assert_eq!(&out[..8], &[10, 20, 30, 255, 40, 50, 60, 255]);
    }

    #[test]
    fn ten_bit_sdr_white_is_full_scale() {
        let picture = [255u8, 255, 255, 255];
        let mut out = vec![0u8; 256];
        encode(&picture, 1, 256, Encoding::Rgb10, &mut out);
        assert_eq!(u32::from_le_bytes(out[..4].try_into().unwrap()), 0xFFFF_FFFF);
    }

    #[test]
    fn rows_land_a_pitch_apart() {
        let picture = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let mut out = vec![0u8; 512];
        encode(&picture, 1, 256, Encoding::Rgba8, &mut out);
        assert_eq!(&out[..3], &[1, 2, 3]);
        assert_eq!(&out[256..259], &[5, 6, 7]);
    }

    #[test]
    fn the_formats_the_swap_chain_uses_are_known() {
        assert_eq!(Encoding::of(DXGI_FORMAT_B8G8R8A8_UNORM), Some(Encoding::Bgra8));
        assert_eq!(Encoding::of(DXGI_FORMAT_R16G16B16A16_FLOAT).map(Encoding::bytes), Some(8));
        assert_eq!(Encoding::of(DXGI_FORMAT_R32_FLOAT), None);
    }
}

/// The process's memory in bytes: in physical memory, and committed.
fn process_memory() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (c.WorkingSetSize as u64, c.PagefileUsage as u64)
}

// ---------------------------------------------------------------------------
// ESP boxes

/// The ESP's boxes (`vix_mods::esp`): each side of a box is a copy of a solid strip, so
/// nothing is painted per frame. One horizontal and one vertical strip per colour (white,
/// red, green), written once.
pub(super) struct EspPanel {
    strips: [[Option<Surface>; 2]; 3],
}

impl EspPanel {
    pub(super) fn new() -> EspPanel {
        EspPanel { strips: Default::default() }
    }

    pub(super) fn draw(&mut self, host: &Host, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource, (width, height): (u32, u32), format: DXGI_FORMAT) {
        if !crate::mods::enabled() {
            return;
        }
        let boxes = vix_mods::esp::boxes();
        if boxes.is_empty() {
            return;
        }
        let Some(encoding) = Encoding::of(format) else {
            return;
        };
        const COLOURS: [[u8; 4]; 3] = [[235, 235, 235, 255], [255, 48, 48, 255], [64, 230, 96, 255]];
        const LONG: u32 = 2048;
        const THIN: u32 = 8;
        for (c, colour) in COLOURS.iter().enumerate() {
            for (o, size) in [(LONG, THIN), (THIN, LONG)].into_iter().enumerate() {
                let slot = &mut self.strips[c][o];
                if Surface::fit(slot, host, size, format, encoding)
                    && let Some(surface) = slot.as_mut()
                {
                    let (w, h) = surface.room;
                    let picture: Vec<u8> = colour.iter().copied().cycle().take((w * h * 4) as usize).collect();
                    surface.write(&picture, w, h);
                }
            }
        }
        let half = height as f32 / 2.0;
        let thick = (height / 540).clamp(2, THIN);
        for b in boxes {
            let to_px = |p: [f32; 2]| (width as f32 / 2.0 + p[0] * half, half - p[1] * half);
            let (tx, ty) = to_px(b.top);
            let (bx, by) = to_px(b.bottom);
            let tall = by - ty;
            if !(tall.is_finite() && tall >= 6.0 && tall < height as f32 * 2.0) {
                continue;
            }
            let wide = tall * 0.45;
            let cx = (tx + bx) / 2.0;
            let (left, top) = ((cx - wide / 2.0) as i32, ty as i32);
            let (w, h) = ((wide as u32).max(thick), (tall as u32).max(thick));
            if left + w as i32 <= 0 || top + h as i32 <= 0 || left >= width as i32 || top >= height as i32 {
                continue;
            }
            let c = usize::from(b.color.min(2));
            let clip = |x: i32, y: i32, w: u32, h: u32| -> Option<((i32, i32), (u32, u32))> {
                let (x0, y0) = (x.max(0), y.max(0));
                let (x1, y1) = ((x + w as i32).min(width as i32), (y + h as i32).min(height as i32));
                (x1 > x0 && y1 > y0).then(|| ((x0, y0), ((x1 - x0) as u32, (y1 - y0) as u32)))
            };
            let sides = [
                (0, clip(left, top, w.min(LONG), thick)),
                (0, clip(left, top + h as i32 - thick as i32, w.min(LONG), thick)),
                (1, clip(left, top, thick, h.min(LONG))),
                (1, clip(left + w as i32 - thick as i32, top, thick, h.min(LONG))),
            ];
            for (o, side) in sides {
                if let (Some((at, size)), Some(surface)) = (side, self.strips[c][o].as_mut()) {
                    surface.copy(list, back, at, size, (width, height), false);
                }
            }
        }
    }
}

/// The panels, kept across frames for the present thread.
static PANELS: std::sync::Mutex<Option<(ModPanel, HudPanel, EspPanel)>> = std::sync::Mutex::new(None);

/// Draws the ESP boxes, the FPS box or notification and the F8 panel over `back`, which is
/// in COPY_DEST on `list`. Called at present, after the frame and before larp's own overlay.
pub(crate) fn record(host: &Host, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource, format: DXGI_FORMAT, width: u32, height: u32) {
    let mut panels = PANELS.lock().unwrap_or_else(|e| e.into_inner());
    let (panel, hud, esp) = panels.get_or_insert_with(|| (ModPanel::new(), HudPanel::new(), EspPanel::new()));
    esp.draw(host, list, back, (width, height), format);
    hud.draw(host, list, back, (width, height), format, None);
    panel.draw(host, list, back, (width, height), format, None);
}

