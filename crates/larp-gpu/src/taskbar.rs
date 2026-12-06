//! The game window's taskbar button: the title's logo, a name, and what a pinned button
//! starts. Without this Windows groups the window under the bare `larp.exe`, which has no
//! icon and cannot start a game by itself. Ported from VIX-PC's `set_pin_icon`.
//!
//! The logo is written as an .ico in `%LOCALAPPDATA%\VIX-PC`; the window gets the shell's
//! relaunch properties. `VIX_WINDOW_TITLE` names the button (else "VIX-PC"); `VIX_RELAUNCH`
//! is what a pinned button starts (else `Start VIX-PC.cmd` next to the build).

use std::path::PathBuf;

/// Gives `hwnd`'s taskbar button the logo `png`, on a thread of its own (COM).
pub fn identify(hwnd: usize, png: Vec<u8>) {
    let _ = std::thread::Builder::new()
        .name("larp-taskbar".into())
        .spawn(move || set(hwnd, &png));
}

/// A one-image .ico around a PNG (Windows reads PNG icons since Vista); an .ico as it is.
pub fn png_to_ico(png: &[u8]) -> Option<Vec<u8>> {
    if png.starts_with(&[0, 0, 1, 0]) {
        return Some(png.to_vec());
    }
    if png.len() < 24 || &png[1..4] != b"PNG" {
        return None;
    }
    let side = |at: usize| {
        let v = u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]);
        if v >= 256 { 0 } else { v as u8 }
    };
    let mut ico = vec![0, 0, 1, 0, 1, 0, side(16), side(20), 0, 0, 1, 0, 32, 0];
    ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes());
    ico.extend_from_slice(png);
    Some(ico)
}

fn relaunch() -> Option<PathBuf> {
    if let Some(own) = std::env::var_os("VIX_RELAUNCH").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(own);
    }
    // <root>\target\release\larp.exe -> <root>.
    let root = std::env::current_exe().ok()?.parent()?.parent()?.parent()?.to_path_buf();
    Some(root.join("Start VIX-PC.cmd")).filter(|p| p.is_file())
}

#[cfg(windows)]
fn set(hwnd: usize, png: &[u8]) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Storage::EnhancedStorage::{
        PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand, PKEY_AppUserModel_RelaunchDisplayNameResource,
        PKEY_AppUserModel_RelaunchIconResource,
    };
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
    use windows::Win32::UI::Shell::SHStrDupW;
    use windows::core::HSTRING;

    let Some(launcher) = relaunch() else {
        return;
    };
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("VIX-PC")) else {
        return;
    };
    let ico = dir.join("logo.ico");
    let Some(bytes) = png_to_ico(png) else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() || std::fs::write(&ico, bytes).is_err() {
        return;
    }
    let name = std::env::var("VIX_WINDOW_TITLE").ok().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "VIX-PC".to_owned());
    let text = |s: &str| -> Option<PROPVARIANT> {
        let mut value = PROPVARIANT::default();
        // SAFETY: a fresh PROPVARIANT made a string one; the string is the shell's
        // allocation, which PropVariantClear (its Drop) frees.
        unsafe {
            let inner = &mut *value.Anonymous.Anonymous;
            inner.Anonymous.pwszVal = SHStrDupW(&HSTRING::from(s)).ok()?;
            inner.vt = VT_LPWSTR;
        }
        Some(value)
    };
    // SAFETY: COM on this thread for the property store, released after.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    // SAFETY: a live window of this process.
    if let Ok(store) = unsafe { SHGetPropertyStoreForWindow::<IPropertyStore>(HWND(hwnd as *mut _)) } {
        let props = [
            (PKEY_AppUserModel_ID, "VIXPC.Game".to_owned()),
            (PKEY_AppUserModel_RelaunchCommand, format!("\"{}\"", launcher.display())),
            (PKEY_AppUserModel_RelaunchDisplayNameResource, name),
            (PKEY_AppUserModel_RelaunchIconResource, format!("{},0", ico.display())),
        ];
        let mut ok = true;
        for (key, value) in &props {
            match text(value) {
                // SAFETY: a valid key and value.
                Some(v) => ok &= unsafe { store.SetValue(key, &v) }.is_ok(),
                None => ok = false,
            }
        }
        // SAFETY: as above.
        ok &= unsafe { store.Commit() }.is_ok();
        tracing::info!(ok, launcher = %launcher.display(), "taskbar: the window's button has the title's logo");
    }
    if com {
        // SAFETY: pairs the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
}

#[cfg(not(windows))]
fn set(_hwnd: usize, _png: &[u8]) {}

#[cfg(test)]
mod tests {
    use super::png_to_ico;

    #[test]
    fn a_png_is_wrapped_as_a_one_image_ico() {
        let mut png = vec![0x89, b'P', b'N', b'G', 13, 10, 26, 10, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        png.extend_from_slice(&150u32.to_be_bytes());
        png.extend_from_slice(&300u32.to_be_bytes());
        png.extend_from_slice(&[0; 8]);
        let ico = png_to_ico(&png).unwrap();
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!((ico[6], ico[7]), (150, 0), "300 is past a byte: 0 means 256 or more");
        assert_eq!(&ico[22..], &png[..]);
        assert!(png_to_ico(b"not a png at all, no.....").is_none());
    }
}
