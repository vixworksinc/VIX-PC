//! The mod menu's painter: chrome, header band, selection bands, border,
//! particles and the FPS box. Pure pixels: it takes the menu's lines and
//! returns RGBA; `modpanel.rs` puts the type on with GDI and copies the
//! picture onto the back buffer.
//!
//! Ported from Leonida-Buns-Menu's `crates/victory-gpu/src/host/modart.rs`
//! (GPL-3.0-or-later); see `crates/victory-mods/NOTICE.md`. Changed: no
//! banner image (the header band is painted from the palette and carries
//! the menu's title), the palette is read once per paint, and the 5x7
//! fallback font is gone (GDI draws all type).

use vix_mods::menu::{self, Kind, Line};

const PINK: [u8; 3] = [255, 45, 149];
const ORANGE: [u8; 3] = [255, 138, 61];
const CYAN: [u8; 3] = [59, 232, 213];
const CREAM: [u8; 3] = [255, 243, 214];
const MUTED: [u8; 3] = [178, 160, 205];
const INK: [u8; 3] = [14, 6, 24];

/// Every colour the panel paints with this frame. The presets keep the stock
/// looks; `custom` takes the named colours from the Colors pages.
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub ink: [u8; 3],
    pub strip: [u8; 3],
    pub note_bg: [u8; 3],
    pub title: [u8; 3],
    pub header: [u8; 3],
    pub item: [u8; 3],
    pub selected_text: [u8; 3],
    pub readout: [u8; 3],
    pub note: [u8; 3],
    pub footer: [u8; 3],
    pub value: [u8; 3],
    pub sel: ([u8; 3], [u8; 3]),
    pub rule: ([u8; 3], [u8; 3]),
}

fn named(name: &str) -> [u8; 3] {
    match name {
        "pink" => [255, 45, 149],
        "magenta" => [255, 60, 170],
        "orange" => [255, 138, 61],
        "gold" => [255, 205, 110],
        "lime" => [140, 255, 120],
        "cyan" => [59, 232, 213],
        "blue" => [80, 140, 255],
        "purple" => [140, 60, 255],
        "red" => [220, 40, 50],
        "white" => [236, 226, 245],
        _ => INK,
    }
}

fn lift(rgb: [u8; 3], amount: f32) -> [u8; 3] {
    blend(rgb, [255, 255, 255], amount)
}

/// The palette as the menu has it now (one lock of the menu).
pub(super) fn palette() -> Palette {
    let m = menu::global();
    let pick = |name: &str, fallback: &str| named(m.choice(name).unwrap_or(fallback));
    let theme = m.choice("menu.theme").unwrap_or("neon");
    let (sel, rule, ink, text, header, readout, footer, value, note) = match theme {
        // Neon: near-black blue-violet glass, a hot pink to electric cyan sweep, bright type.
        "neon" => (
            ([255, 46, 160], [120, 70, 255]),
            ([255, 46, 160], [40, 220, 255]),
            [12, 10, 26],
            [236, 236, 250],
            [120, 232, 255],
            [120, 232, 255],
            [170, 160, 210],
            [255, 214, 120],
            [150, 146, 190],
        ),
        // VIX-PC: a beach at dusk. Deep violet panel, a pink-to-peach sunset band on the
        // selected row, lavender sky for text and edges.
        "vix" => (
            ([236, 138, 196], [250, 182, 132]),
            ([196, 150, 230], [250, 182, 132]),
            [34, 20, 50],
            [246, 232, 246],
            [250, 190, 150],
            [205, 172, 240],
            [226, 182, 212],
            [255, 202, 152],
            [172, 142, 198],
        ),
        "vice" => (            ([255, 60, 170], [255, 130, 220]),
            (CYAN, PINK),
            INK,
            [236, 226, 245],
            CREAM,
            CYAN,
            CREAM,
            CREAM,
            MUTED,
        ),
        "mono" => (
            ([198, 198, 208], [152, 152, 166]),
            ([206, 206, 218], [122, 122, 142]),
            [10, 10, 12],
            [232, 232, 236],
            [220, 220, 228],
            [210, 210, 220],
            [210, 210, 220],
            [200, 200, 210],
            [154, 154, 164],
        ),
        "custom" => (
            (pick("menu.color.sel.a", "orange"), pick("menu.color.sel.b", "gold")),
            (pick("menu.color.edge.a", "pink"), pick("menu.color.edge.b", "orange")),
            pick("menu.color.ink", "ink"),
            pick("menu.color.text", "white"),
            pick("menu.color.header", "orange"),
            pick("menu.color.readout", "cyan"),
            pick("menu.color.footer", "gold"),
            pick("menu.color.value", "gold"),
            pick("menu.color.note", "white"),
        ),
        _ => (
            ([255, 150, 55], [255, 205, 110]),
            (PINK, ORANGE),
            INK,
            [236, 226, 245],
            [255, 196, 140],
            [216, 206, 230],
            [255, 214, 160],
            [255, 190, 120],
            MUTED,
        ),
    };
    let custom = theme == "custom";
    let mid = blend(sel.0, sel.1, 0.5);
    let luma =
        (i32::from(mid[0]) * 299 + i32::from(mid[1]) * 587 + i32::from(mid[2]) * 114) / 1000;
    let selected_text = if custom {
        pick("menu.color.selected", if luma > 140 { "ink" } else { "white" })
    } else if luma > 140 {
        [26, 12, 24]
    } else {
        CREAM
    };
    Palette {
        ink,
        strip: if custom { pick("menu.color.strip", "ink") } else { lift(ink, 0.10) },
        note_bg: lift(ink, 0.05),
        title: if custom { pick("menu.color.title", "white") } else { CREAM },
        header,
        item: text,
        selected_text,
        readout,
        note,
        footer,
        value,
        sel,
        rule,
    }
}

pub(super) struct Layout {
    pub panel_w: i32,
    pub panel_h: i32,
    /// Height of the header band (0 when it is off).
    pub header_h: i32,
    /// Pixels of air inside the panel.
    pub pad: i32,
    /// Distance between two rows.
    pub line_h: i32,
    /// The top of the first row of text.
    pub text_top: i32,
    /// The left edge of the text.
    pub left: i32,
    /// The dot size it settled on.
    pub scale: usize,
    /// Characters per row before the text wraps.
    pub columns: usize,
}

#[derive(Debug, Clone)]
pub(super) struct Row {
    /// Index into the lines it was wrapped from.
    pub line: usize,
    pub text: String,
    pub right: String,
    pub kind: Kind,
}

/// The FPS box: its lines and a ten-second trace under them.
pub(super) fn hud_layout(lines: &[Line], scale: usize) -> Layout {
    let scale = scale.max(1);
    let pad = 8 * scale as i32;
    let line_h = 14 * scale as i32;
    let widest = lines.iter().map(|l| l.text.chars().count()).max().unwrap_or(1) as i32;
    let graph_h = 30 * scale as i32;
    Layout {
        panel_w: (widest * 7 * scale as i32 + 2 * pad).max(72 * scale as i32),
        panel_h: lines.len().max(1) as i32 * line_h + 2 * pad + graph_h,
        header_h: 0,
        pad,
        line_h,
        text_top: pad,
        left: pad,
        scale,
        columns: 200,
    }
}

/// A notification: one line, a thin accent on the left and a hairline under it.
pub(super) fn toast_layout(lines: &[Line], scale: usize) -> Layout {
    let scale = scale.max(1);
    let pad = 10 * scale as i32;
    let line_h = 14 * scale as i32;
    let widest = lines.iter().map(|l| l.text.chars().count()).max().unwrap_or(1) as i32;
    Layout {
        panel_w: (widest * 7 * scale as i32 + 2 * pad).max(64 * scale as i32),
        panel_h: lines.len().max(1) as i32 * line_h + 2 * pad,
        header_h: 0,
        pad,
        line_h,
        text_top: pad,
        left: pad,
        scale,
        columns: 200,
    }
}

pub(super) fn rasterise_toast(w: u32, h: u32, scale: usize, pal: &Palette) -> Vec<u8> {
    let (wi, hi) = (w as usize, h as usize);
    let mut px = vec![0u8; wi * hi * 4];
    if wi == 0 || hi == 0 {
        return px;
    }
    let scale = scale.max(1) as i32;
    fill(&mut px, wi, hi, 0, 0, w as i32, h as i32, pal.ink, 0.78);
    let (from, to) = pal.rule;
    fill(&mut px, wi, hi, 0, 0, 3 * scale, h as i32, from, 0.95);
    fill_gradient(&mut px, wi, hi, 0, (h as i32 - scale).max(0), w as i32, scale, from, to, 0.8);
    px
}

pub(super) fn rasterise_hud(
    w: u32,
    h: u32,
    samples: &[f32],
    rows: usize,
    scale: usize,
    pal: &Palette,
) -> Vec<u8> {
    let (wi, hi) = (w as usize, h as usize);
    let mut px = vec![0u8; wi * hi * 4];
    if wi == 0 || hi == 0 {
        return px;
    }
    let scale = scale.max(1) as i32;
    fill(&mut px, wi, hi, 0, 0, w as i32, h as i32, pal.ink, 0.72);
    let (from, to) = pal.rule;
    fill(&mut px, wi, hi, 0, 0, 4 * scale, h as i32, from, 0.95);
    fill_gradient(&mut px, wi, hi, 0, h as i32 - 2 * scale, w as i32, 2 * scale, from, to, 0.95);
    // The trace: the last ten seconds of frame rate, newest at the right.
    let pad = 8 * scale;
    let line_h = 14 * scale;
    let (gx, gw) = (pad, w as i32 - 2 * pad);
    let gy = pad + rows.max(1) as i32 * line_h + pad / 2;
    let gh = h as i32 - pad - gy;
    if gw <= 0 || gh <= 0 {
        return px;
    }
    // The top is the next whole 30 fps above the busiest sample, so the trace
    // does not breathe as the rate moves.
    let top = samples.iter().copied().fold(60.0f32, f32::max);
    let peak = ((top / 30.0).ceil() * 30.0).max(60.0);
    let value_y = |v: f32| gy + gh - ((v.clamp(0.0, peak) / peak) * gh as f32).round() as i32;
    let dash = (4 * scale).max(3);
    let mut mark = 30.0;
    while mark < peak {
        let y = value_y(mark);
        let mut x = gx;
        while x < gx + gw {
            fill(&mut px, wi, hi, x, y, dash.min(gx + gw - x), 1, [255, 255, 255], 0.11);
            x += dash * 2;
        }
        mark += 30.0;
    }
    fill(&mut px, wi, hi, gx, gy + gh, gw, 1, from, 0.5);
    if samples.len() >= 2 {
        let step = gw as f32 / (samples.len() - 1).max(1) as f32;
        let thick = scale.max(1);
        for (i, value) in samples.iter().enumerate() {
            let x = gx + (i as f32 * step).round() as i32;
            let next = if i + 1 < samples.len() {
                gx + ((i + 1) as f32 * step).round() as i32
            } else {
                gx + gw
            };
            let y = value_y(*value);
            let height = (gy + gh - y).max(1);
            fill(&mut px, wi, hi, x, y, (next - x).max(1), height, from, 0.12);
        }
        let mut previous: Option<(i32, i32)> = None;
        for (i, value) in samples.iter().enumerate() {
            let x = gx + (i as f32 * step).round() as i32;
            let y = value_y(*value);
            if let Some((x0, y0)) = previous {
                let dx = (x - x0).max(1);
                for s in 0..=dx {
                    let yy = y0 + (y - y0) * s / dx;
                    fill(&mut px, wi, hi, x0 + s, yy - thick / 2, 1, thick, to, 1.0);
                }
            }
            previous = Some((x, y));
        }
    }
    px
}

/// The panel's layout for `lines` at `unit` (1 = the base size at 1080p/2).
pub(super) fn layout(width: u32, lines: &[Line], unit: f32) -> Layout {
    let panel_w = (width as i32).max(64);
    let mut unit = unit.max(0.25);
    let tscale = menu::text_scale().clamp(0.5, 2.0);
    // Only the list may widen the panel; the hint wraps instead.
    let longest = lines
        .iter()
        .filter(|line| line.kind != Kind::Note)
        .map(|line| line.text.chars().count())
        .max()
        .unwrap_or(1) as f32;
    while unit > 0.25 && (longest * 6.0 * tscale + 20.0) * unit > panel_w as f32 {
        unit = (unit - 0.25).max(0.25);
    }
    let pad = (7.0 * unit).round().max(1.0) as i32;
    let line_h = (17.0 * unit * tscale * menu::spacing_factor()).round().max(5.0) as i32;
    let header_h = if menu::toggle("menu.banner") {
        (24.0 * unit * menu::header_factor()).round() as i32
    } else {
        0
    };
    let widest_right = lines.iter().map(|l| l.right.chars().count()).max().unwrap_or(0) as i32;
    let char_w = (6.0 * unit * tscale).max(1.0);
    let right_col = if widest_right == 0 {
        0
    } else {
        ((widest_right as f32 + 2.0) * char_w) as i32
    };
    let columns = (((panel_w - 2 * pad - right_col) as f32) / char_w).max(8.0) as usize;
    let mut rows = 0usize;
    for (i, line) in lines.iter().enumerate() {
        let chars = line.text.chars().count();
        let mut height = if chars == 0 { 1 } else { chars.div_ceil(columns) };
        // The hint keeps a fixed two-row band, so the panel does not jump as
        // the cursor moves between short and long hints.
        if i + 1 == lines.len() && line.kind == Kind::Note {
            height = height.max(2);
        }
        rows += height;
    }
    let text_top = header_h + pad / 2;
    let panel_h = (text_top + rows as i32 * line_h + pad / 2).max(line_h);
    Layout {
        panel_w,
        panel_h,
        header_h,
        pad,
        line_h,
        text_top,
        left: pad,
        scale: unit.round().max(1.0) as usize,
        columns,
    }
}

/// The chrome under the type: backdrop, header band, row strips.
pub(super) fn rasterise_chrome(
    width: u32,
    height: u32,
    lines: &[Line],
    lay: &Layout,
    pal: &Palette,
    motion: &Motion,
) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut px = vec![0u8; w * h * 4];
    if lines.is_empty() {
        return px;
    }
    let panel_w = lay.panel_w;
    let line_h = lay.line_h;
    fill(&mut px, w, h, 0, 0, panel_w, lay.panel_h, pal.ink, opacity());
    // A faint vertical wash: lighter at the top, so the panel reads as glass, not a flat box.
    let wash = lift(pal.ink, 0.06);
    let steps = 8;
    for s in 0..steps {
        let y0 = lay.header_h + (lay.panel_h - lay.header_h) * s / steps;
        let y1 = lay.header_h + (lay.panel_h - lay.header_h) * (s + 1) / steps;
        fill(&mut px, w, h, 0, y0, panel_w, y1 - y0, wash, 0.5 * (1.0 - s as f32 / steps as f32));
    }
    let t = motion.time;
    if lay.header_h > 0 {
        // The band: the rule's two colours, dimmed toward the backdrop; in motion the
        // colours breathe and a light sweeps across.
        let (a, b) = pal.rule;
        let (a, b) = if menu::choice("menu.theme") == Some("vix") {
            (pal.strip, pal.strip)
        } else {
            let swing = if motion.on { (t * 0.8).sin() * 0.12 } else { 0.0 };
            (blend(a, pal.ink, 0.35 + swing), blend(b, pal.ink, 0.35 - swing))
        };
        fill_gradient(&mut px, w, h, 0, 0, panel_w, lay.header_h, a, b, 0.95);
        if motion.on {
            shine(&mut px, w, h, 0, 0, panel_w, lay.header_h, t * 0.45, 0.22);
        }
    }
    fill_gradient(&mut px, w, h, 0, lay.header_h, panel_w, 2 * lay.scale as i32, pal.rule.0, pal.rule.1, 0.95);
    let rows = wrap(lines, lay.columns);
    let last = rows.len().saturating_sub(1);
    // The selection: a gliding bar (it eases from the last row to this one), a bright
    // edge on the left that pulses, and a light that sweeps across it.
    if let Some(sel_y) = motion.sel_y {
        let y = sel_y.round() as i32;
        let pulse = if motion.on { 0.75 + 0.25 * (t * 4.0).sin() } else { 1.0 };
        fill_gradient(&mut px, w, h, 0, y, panel_w, line_h, pal.sel.0, pal.sel.1, 0.92);
        fill(&mut px, w, h, 0, y, panel_w, 1, [255, 255, 255], 0.18);
        fill(&mut px, w, h, 0, y + line_h - 1, panel_w, 1, [0, 0, 0], 0.25);
        let edge = (3 * lay.scale as i32).max(3);
        fill(&mut px, w, h, 0, y, edge, line_h, lift(pal.sel.0, 0.55), pulse);
        if motion.on {
            shine(&mut px, w, h, 0, y, panel_w, line_h, t * 0.6 + 0.3, 0.28);
        }
    }
    for (i, row) in rows.iter().enumerate() {
        let y = lay.text_top + i as i32 * line_h;
        match row.kind {
            Kind::Selected => {}
            Kind::Item | Kind::Readout if i % 2 == 1 => {
                fill(&mut px, w, h, 0, y, panel_w, line_h, [255, 255, 255], 0.025);
            }
            Kind::Header | Kind::Footer => {
                fill(&mut px, w, h, 0, y, panel_w, line_h, pal.strip, 0.9);
                let edge = if row.kind == Kind::Header { y } else { y - 1 };
                fill_gradient(&mut px, w, h, 0, edge, panel_w, 1, pal.rule.0, pal.rule.1, 0.95);
            }
            Kind::Note if i == last && !row.text.is_empty() => {
                fill(&mut px, w, h, 0, y, panel_w, line_h, pal.note_bg, 0.85);
            }
            _ => {}
        }
    }
    // Toggles: a switch instead of ON / OFF.
    for (i, row) in rows.iter().enumerate() {
        let on = match row.right.as_str() {
            "ON" => true,
            "OFF" => false,
            _ => continue,
        };
        let y = lay.text_top + i as i32 * line_h;
        draw_switch(&mut px, w, h, panel_w - lay.pad, y, line_h, on, row.kind == Kind::Selected, pal);
    }
    px
}

/// Where the switch for a row sits: its width (right-aligned at `right`).
pub(super) fn switch_width(line_h: i32) -> i32 {
    (line_h * 17 / 10).max(14)
}

/// An on/off switch: a rounded track and a round knob.
#[allow(clippy::too_many_arguments)]
fn draw_switch(px: &mut [u8], w: usize, h: usize, right: i32, y: i32, line_h: i32, on: bool, selected: bool, pal: &Palette) {
    let th = (line_h * 11 / 20).max(8);
    let tw = switch_width(line_h);
    let x = right - tw;
    let ty = y + (line_h - th) / 2;
    let r = th / 2;
    let (track, alpha) = if on {
        (blend(pal.rule.0, pal.rule.1, 0.5), 1.0)
    } else if selected {
        ([20, 16, 34], 0.55)
    } else {
        ([255, 255, 255], 0.10)
    };
    pill(px, w, h, x, ty, tw, th, track, alpha);
    if on {
        fill_gradient_clip(px, w, h, x, ty, tw, th, pal.rule.0, pal.rule.1, r);
    }
    let knob_r = (r - 2).max(2);
    let cx = if on { x + tw - r } else { x + r };
    let knob = if on { [255, 255, 255] } else { blend([255, 255, 255], pal.ink, 0.35) };
    disc(px, w, h, cx, ty + r, knob_r, knob, 1.0);
}

/// A rounded bar (ends are half-discs).
#[allow(clippy::too_many_arguments)]
fn pill(px: &mut [u8], w: usize, h: usize, x: i32, y: i32, rw: i32, rh: i32, rgb: [u8; 3], alpha: f32) {
    let r = rh / 2;
    fill(px, w, h, x + r, y, (rw - 2 * r).max(0), rh, rgb, alpha);
    half_disc(px, w, h, x + r, y + r, r, rgb, alpha, true);
    half_disc(px, w, h, x + rw - r, y + r, r, rgb, alpha, false);
}

/// The gradient inside a pill's outline.
#[allow(clippy::too_many_arguments)]
fn fill_gradient_clip(px: &mut [u8], w: usize, h: usize, x: i32, y: i32, rw: i32, rh: i32, from: [u8; 3], to: [u8; 3], r: i32) {
    let span = (rw - 1).max(1) as f32;
    for column in 0..rw {
        let dx = if column < r { r - column } else if column >= rw - r { column - (rw - r) + 1 } else { 0 };
        let cut = if dx > 0 {
            let dy = ((r * r - dx * dx).max(0) as f32).sqrt() as i32;
            r - dy
        } else {
            0
        };
        fill(px, w, h, x + column, y + cut, 1, (rh - 2 * cut).max(0), blend(from, to, column as f32 / span), 1.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn half_disc(px: &mut [u8], w: usize, h: usize, cx: i32, cy: i32, r: i32, rgb: [u8; 3], alpha: f32, left: bool) {
    for dy in -r..r {
        let half = ((r * r - dy * dy).max(0) as f32).sqrt() as i32;
        if left {
            fill(px, w, h, cx - half, cy + dy, half, 1, rgb, alpha);
        } else {
            fill(px, w, h, cx, cy + dy, half, 1, rgb, alpha);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn disc(px: &mut [u8], w: usize, h: usize, cx: i32, cy: i32, r: i32, rgb: [u8; 3], alpha: f32) {
    for dy in -r..=r {
        let half = ((r * r - dy * dy).max(0) as f32).sqrt() as i32;
        fill(px, w, h, cx - half, cy + dy, 2 * half + 1, 1, rgb, alpha);
    }
}

/// A slanted band of light crossing `x..x+rw` once per unit of `phase` (then a rest).
#[allow(clippy::too_many_arguments)]
fn shine(px: &mut [u8], w: usize, h: usize, x: i32, y: i32, rw: i32, rh: i32, phase: f32, strength: f32) {
    let cycle = phase.rem_euclid(1.0) * 1.8 - 0.4;
    if !(-0.4..=1.2).contains(&cycle) {
        return;
    }
    let band = (rw / 6).max(8) as f32;
    let centre = x as f32 + cycle * rw as f32;
    for row in 0..rh {
        let slant = (rh - row) as f32 * 0.6;
        let c = centre + slant;
        let x0 = (c - band).floor() as i32;
        let x1 = (c + band).ceil() as i32;
        for column in x0.max(x)..x1.min(x + rw) {
            let d = ((column as f32 - c) / band).abs();
            let a = (1.0 - d).max(0.0);
            if a > 0.0 {
                fill(px, w, h, column, y + row, 1, 1, [255, 255, 255], strength * a * a);
            }
        }
    }
}

/// What moves in this paint: the clock, where the selection bar is now, and how far
/// each row's entrance has got.
pub(super) struct Motion {
    pub time: f32,
    /// Whether motion is switched on (Menu Settings: Animations).
    pub on: bool,
    /// The selection bar's top, mid-glide.
    pub sel_y: Option<f32>,
    /// Seconds since this page appeared (rows slide in over the first quarter second).
    pub since_page: f32,
    /// Whether something is still moving toward rest (paint often until it settles).
    pub busy: bool,
}

impl Motion {
    /// How far row `i` has slid in: 0 = not yet, 1 = in place.
    pub fn entrance(&self, i: usize) -> f32 {
        if !self.on {
            return 1.0;
        }
        let t = (self.since_page - i as f32 * 0.018) / 0.16;
        let t = t.clamp(0.0, 1.0);
        1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t)
    }
}

struct MotionState {
    sel_y: Option<f32>,
    at: std::time::Instant,
    page: String,
    page_at: std::time::Instant,
}

static MOTION: std::sync::Mutex<Option<MotionState>> = std::sync::Mutex::new(None);

/// Steps the animations to now: `page` names the page (a new one replays the entrance,
/// as does reopening after a while), `target` is the selected row's top.
pub(super) fn step_motion(page: &str, target: Option<f32>) -> Motion {
    let now = std::time::Instant::now();
    let on = menu::toggle("menu.motion");
    let mut guard = MOTION.lock().unwrap_or_else(|e| e.into_inner());
    let st = guard.get_or_insert_with(|| MotionState { sel_y: None, at: now, page: String::new(), page_at: now });
    let gap = now.duration_since(st.at).as_secs_f32();
    if st.page != page || gap > 0.5 {
        st.page = page.to_owned();
        st.page_at = now;
        st.sel_y = None;
    }
    st.sel_y = match (st.sel_y, target) {
        (Some(from), Some(to)) if on => {
            // Exponential glide: about 90% of the way in 0.1 s, whatever the frame rate.
            let k = 1.0 - (-gap.min(0.1) * 22.0).exp();
            let next = from + (to - from) * k;
            Some(if (to - next).abs() < 0.5 { to } else { next })
        }
        (_, to) => to,
    };
    st.at = now;
    let since_page = now.duration_since(st.page_at).as_secs_f32();
    let gliding = matches!((st.sel_y, target), (Some(a), Some(b)) if (a - b).abs() >= 0.5);
    Motion {
        time: seconds(),
        on,
        sel_y: st.sel_y,
        since_page,
        busy: on && (gliding || since_page < 0.45),
    }
}

/// Word wrap: a line longer than the panel becomes several rows, and the
/// value column rides the first of them.
pub(super) fn wrap(lines: &[Line], columns: usize) -> Vec<Row> {
    let columns = columns.max(8);
    let mut rows = Vec::new();
    for (line, source) in lines.iter().enumerate() {
        if source.text.is_empty() {
            rows.push(Row {
                line,
                text: String::new(),
                right: source.right.clone(),
                kind: source.kind,
            });
            continue;
        }
        let mut rest = source.text.clone();
        let mut right = source.right.clone();
        while !rest.is_empty() {
            if rest.chars().count() <= columns {
                rows.push(Row {
                    line,
                    text: rest,
                    right: std::mem::take(&mut right),
                    kind: source.kind,
                });
                break;
            }
            let head: Vec<char> = rest.chars().take(columns).collect();
            let cut = head
                .iter()
                .rposition(|c| *c == ' ')
                .map(|at| at + 1)
                .unwrap_or(columns);
            let piece: String = rest.chars().take(cut).collect();
            rows.push(Row {
                line,
                text: piece.trim_end().to_owned(),
                right: std::mem::take(&mut right),
                kind: source.kind,
            });
            let tail: String = rest.chars().skip(cut).collect();
            rest = tail.trim_start().to_owned();
        }
    }
    rows
}

/// The type's colour for a line's left column.
pub(super) fn left_colour(pal: &Palette, kind: Kind) -> [u8; 3] {
    match kind {
        Kind::Title => pal.title,
        Kind::Header => pal.header,
        Kind::Item | Kind::Readout => pal.item,
        Kind::Selected => pal.selected_text,
        Kind::Note => pal.note,
        Kind::Footer => pal.footer,
    }
}

/// The type's colour for the value column.
pub(super) fn right_colour(pal: &Palette, kind: Kind) -> [u8; 3] {
    match kind {
        Kind::Selected => pal.selected_text,
        Kind::Readout => pal.readout,
        Kind::Header | Kind::Footer => pal.title,
        Kind::Note => pal.note,
        Kind::Title | Kind::Item => pal.value,
    }
}

#[allow(clippy::too_many_arguments)]
fn fill(px: &mut [u8], w: usize, h: usize, x: i32, y: i32, rw: i32, rh: i32, rgb: [u8; 3], alpha: f32) {
    let x1 = (x + rw).clamp(0, w as i32);
    let y1 = (y + rh).clamp(0, h as i32);
    let x0 = x.clamp(0, w as i32);
    let y0 = y.clamp(0, h as i32);
    // Integer blending (the panel repaints while it animates, so this is the hot loop).
    let a = (alpha.clamp(0.0, 1.0) * 256.0).round() as u32;
    if a == 0 {
        return;
    }
    let inv = 256 - a;
    let src = [u32::from(rgb[0]) * a, u32::from(rgb[1]) * a, u32::from(rgb[2]) * a];
    for row in y0..y1 {
        let base = row as usize * w;
        for column in x0..x1 {
            let i = (base + column as usize) * 4;
            px[i] = ((src[0] + u32::from(px[i]) * inv) >> 8) as u8;
            px[i + 1] = ((src[1] + u32::from(px[i + 1]) * inv) >> 8) as u8;
            px[i + 2] = ((src[2] + u32::from(px[i + 2]) * inv) >> 8) as u8;
            let da = u32::from(px[i + 3]);
            px[i + 3] = ((a * 255 + da * inv) >> 8).min(255) as u8;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_gradient(
    px: &mut [u8],
    w: usize,
    h: usize,
    x: i32,
    y: i32,
    rw: i32,
    rh: i32,
    from: [u8; 3],
    to: [u8; 3],
    alpha: f32,
) {
    if rw <= 0 || rh <= 0 {
        return;
    }
    let span = (rw - 1).max(1) as f32;
    for column in 0..rw {
        fill(px, w, h, x + column, y, 1, rh, blend(from, to, column as f32 / span), alpha);
    }
}

/// The animated edge around the panel.
pub(super) fn draw_border(px: &mut [u8], w: usize, h: usize, pal: &Palette) {
    if !menu::toggle("menu.border") || w == 0 || h == 0 {
        return;
    }
    let t = seconds();
    let bw = menu::border_width().max(1);
    let speed = menu::border_speed();
    for i in 0..h as i32 {
        let shade = sweep(pal, i as f32 / h as f32 + t * speed + 0.3);
        fill(px, w, h, 0, i, bw, 1, shade, 0.95);
        fill(px, w, h, w as i32 - bw, i, bw, 1, shade, 0.95);
    }
    for i in 0..w as i32 {
        let shade = sweep(pal, i as f32 / w as f32 + t * speed);
        fill(px, w, h, i, 0, 1, bw, shade, 0.95);
        fill(px, w, h, i, h as i32 - bw, 1, bw, shade, 0.95);
    }
}

/// Specks drifting over the header band.
pub(super) fn draw_particles(px: &mut [u8], w: usize, h: usize, header_h: usize, pal: &Palette) {
    if !menu::toggle("menu.particles") || header_h == 0 || w == 0 || h == 0 {
        return;
    }
    let t = seconds();
    let amount = menu::particle_amount();
    let speed = menu::particle_speed();
    for i in 0..amount {
        let seed = i.wrapping_mul(2_654_435_761) as usize;
        let drift = ((t * speed + i as f32).sin() * 6.0) as i32;
        let x = (seed / 7) % w;
        let y = (((seed / 97) % header_h) as i32 + drift).clamp(0, header_h as i32 - 1);
        let twinkle = ((t * 2.0 + i as f32 * 1.7).sin() * 0.5 + 0.5) * 0.9;
        let shade = match i % 3 {
            0 => pal.rule.0,
            1 => pal.sel.1,
            _ => pal.title,
        };
        let size = if i % 5 == 0 { 3 } else { 2 };
        fill(px, w, h, x as i32, y, size, size, shade, twinkle);
    }
}

/// Whether the panel moves on its own (border or particles), so it is
/// repainted a few times a second even when nothing else changed.
pub(super) fn animated() -> bool {
    menu::toggle("menu.motion")
        || menu::toggle("menu.border")
        || (menu::toggle("menu.particles") && menu::toggle("menu.banner"))
}

/// A point on the rule's loop: a, the middle, b, back to a.
fn sweep(pal: &Palette, t: f32) -> [u8; 3] {
    let (a, b) = pal.rule;
    let stops = [a, blend(a, b, 0.5), b, a];
    let scaled = t.rem_euclid(1.0) * 3.0;
    let one = (scaled.floor() as usize).min(2);
    blend(stops[one], stops[one + 1], scaled - one as f32)
}

pub(super) fn opacity() -> f32 {
    match menu::choice("menu.opacity") {
        Some("solid") => 0.97,
        Some("clear") => 0.62,
        _ => 0.86,
    }
}

pub(super) fn seconds() -> f32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f32()
}

/// `blend` for the panel: `from` toward `to` by `t`.
pub(super) fn mix(from: [u8; 3], to: [u8; 3], t: f32) -> [u8; 3] {
    blend(from, to, t)
}

fn blend(from: [u8; 3], to: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let mut out = [0u8; 3];
    for c in 0..3 {
        let a = f32::from(from[c]);
        let b = f32::from(to[c]);
        out[c] = (a + (b - a) * t).round().clamp(0.0, 255.0) as u8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, kind: Kind) -> Line {
        Line::left(text, kind)
    }

    #[test]
    fn wrap_keeps_the_value_on_the_first_row() {
        let lines = [Line::both("one two three four five", "ON", Kind::Item)];
        let rows = wrap(&lines, 9);
        assert!(rows.len() > 1);
        assert_eq!(rows[0].right, "ON");
        assert!(rows[1..].iter().all(|r| r.right.is_empty()));
        assert!(rows.iter().all(|r| r.line == 0));
    }

    #[test]
    fn the_hud_box_fits_its_lines() {
        let lines = [line("60 FPS", Kind::Title), line("FRAME 16.7 MS", Kind::Note)];
        let lay = hud_layout(&lines, 3);
        assert!(lay.panel_w >= 13 * 7 * 3);
        assert!(lay.panel_h > 2 * lay.line_h);
    }

    #[test]
    fn the_rule_loop_starts_and_ends_on_the_first_colour() {
        let pal = Palette {
            ink: INK,
            strip: INK,
            note_bg: INK,
            title: CREAM,
            header: CREAM,
            item: CREAM,
            selected_text: INK,
            readout: CYAN,
            note: MUTED,
            footer: CREAM,
            value: CREAM,
            sel: (ORANGE, PINK),
            rule: (PINK, ORANGE),
        };
        assert_eq!(sweep(&pal, 0.0), PINK);
        assert_eq!(sweep(&pal, 0.999_99), PINK);
        assert_eq!(sweep(&pal, 2.0 / 3.0), ORANGE);
    }
}
