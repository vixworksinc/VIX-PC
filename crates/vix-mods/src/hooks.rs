//! Hooks, and the pattern scan that finds what to hook.
//!
//! A hook writes an absolute jump over the first bytes of a function we did not
//! write, and keeps the bytes it replaced so it can put them back. The bytes it
//! replaced are also copied into an executable buffer with a jump back to the
//! rest of the function: the trampoline, which a detour calls to run the
//! original.
//!
//! Three rules, because a wrong hook is a crash inside the title and not an
//! error at our call site:
//!
//! * the prologue must be at least [`JUMP_LEN`] bytes of whole instructions, so
//!   the patch covers them exactly and the trampoline resumes on a boundary;
//! * the prologue must not contain a relative branch, because copying one moves
//!   its target somewhere it is not;
//! * install while the title's own threads are stopped or not yet started.
//!   Patching a function that another thread is executing is not safe, and this
//!   module does not suspend anything for you.

use std::sync::Mutex;

/// Bytes an absolute jump takes: `FF 25 00 00 00 00` then the target as eight
/// bytes. The shortest patch that reaches anywhere in the address space without
/// caring how far away the detour is.
pub const JUMP_LEN: usize = 14;

/// A function we have patched, as the menu and the dump report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// The name the installer chose.
    pub name: &'static str,
    /// The address that now jumps elsewhere.
    pub target: usize,
    /// Where the detour is.
    pub detour: usize,
}

static INSTALLED: Mutex<Vec<Installed>> = Mutex::new(Vec::new());

/// Every hook installed right now.
pub fn installed() -> Vec<Installed> {
    INSTALLED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// A byte pattern: hex bytes and `?` or `??` for a wildcard.
///
/// `Pattern::parse("48 8B 05 ? ? ? ? 48 85 C0")` matches a `mov rax, [rip+n]`
/// whatever the displacement is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    bytes: Vec<Option<u8>>,
}

impl Pattern {
    /// Parses the text form. Anything that is not two hex digits or a wildcard
    /// is an error rather than a silently shorter pattern.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let mut bytes = Vec::new();
        for token in text.split_whitespace() {
            if token == "?" || token == "??" {
                bytes.push(None);
                continue;
            }
            anyhow::ensure!(token.len() == 2, "pattern token {token:?} is not two digits");
            let byte = u8::from_str_radix(token, 16)
                .map_err(|_| anyhow::anyhow!("pattern token {token:?} is not hex"))?;
            bytes.push(Some(byte));
        }
        anyhow::ensure!(!bytes.is_empty(), "empty pattern");
        Ok(Pattern { bytes })
    }

    /// How many bytes the pattern covers.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether the pattern covers nothing (never, for a parsed pattern).
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// The first address in `base .. base + len` where the pattern matches.
    ///
    /// # Safety
    ///
    /// `base` and `len` must describe readable memory.
    pub unsafe fn find(&self, base: usize, len: usize) -> Option<usize> {
        if len < self.bytes.len() {
            return None;
        }
        // SAFETY: the caller promises the range is readable.
        let bytes = unsafe { std::slice::from_raw_parts(base as *const u8, len) };
        let first = self.bytes.iter().position(Option::is_some)?;
        let last = base + len - self.bytes.len();
        let mut at = base + first;
        while at <= last {
            let offset = at - base;
            let window = &bytes[offset..offset + self.bytes.len()];
            if window
                .iter()
                .zip(&self.bytes)
                .all(|(found, wanted)| wanted.is_none_or(|b| b == *found))
            {
                return Some(at);
            }
            // Skip to the next candidate for the first fixed byte.
            let Some(fixed) = self.bytes[first] else { return None };
            let rest = &bytes[offset + 1..];
            let Some(next) = memchr_byte(rest, fixed) else {
                return None;
            };
            at += 1 + next;
        }
        None
    }
}

/// The index of the first `needle` in `haystack`, without pulling in a matcher
/// crate for one loop.
fn memchr_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    haystack.iter().position(|b| *b == needle)
}

/// A patched function. Dropping it puts the original bytes back.
#[derive(Debug)]
pub struct Hook {
    name: &'static str,
    target: usize,
    detour: usize,
    original: Vec<u8>,
    trampoline: usize,
    installed: bool,
}

impl Hook {
    /// Writes an absolute jump to `detour` over the first `prologue_len` bytes
    /// of `target` and builds the trampoline.
    ///
    /// `prologue_len` is how many whole instructions the patch must cover; it
    /// has to be at least [`JUMP_LEN`]. The caller knows the function's shape,
    /// so the caller decides; this function only refuses what it can prove is
    /// wrong (a relative branch in the covered bytes).
    ///
    /// # Safety
    ///
    /// `target` must be the start of a function in executable memory, `detour`
    /// must have the same signature and calling convention as it, and no other
    /// thread may be executing the covered bytes.
    pub unsafe fn install(
        name: &'static str,
        target: usize,
        detour: usize,
        prologue_len: usize,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(target != 0, "hook {name}: target is null");
        anyhow::ensure!(detour != 0, "hook {name}: detour is null");
        anyhow::ensure!(
            prologue_len >= JUMP_LEN,
            "hook {name}: a prologue of {prologue_len} bytes cannot hold a {} byte jump",
            JUMP_LEN
        );
        // SAFETY: the caller promises readable, executable memory.
        // Copied now: the patch below overwrites the bytes a slice would alias,
        // and a hook that kept the jump instead of the original could not put
        // the function back.
        let original = unsafe { std::slice::from_raw_parts(target as *const u8, prologue_len) }
            .to_vec();
        if let Some(at) = relative_branch(&original) {
            anyhow::bail!(
                "hook {name}: byte {at:#x} of the prologue is a relative branch; \
                 pick a target whose first {prologue_len} bytes do not jump"
            );
        }
        // SAFETY: the caller promises the covered bytes are not running.
        let trampoline = unsafe { build_trampoline(name, &original, target + prologue_len)? };
        // SAFETY: the caller promises the target starts a function and nothing
        // is executing it.
        unsafe { patch(target, detour)? };
        let hook = Hook {
            name,
            target,
            detour,
            original,
            trampoline,
            installed: true,
        };
        INSTALLED.lock().unwrap_or_else(|e| e.into_inner()).push(Installed {
            name,
            target,
            detour,
        });
        tracing::info!(hook = name, target = format_args!("{target:#x}"), detour = format_args!("{detour:#x}"), "hook installed");
        Ok(hook)
    }

    /// Like [`Hook::install`], but checks that `target` begins with the exact
    /// pre-verified instruction sequence `expected_prologue` instead of running
    /// the heuristic `relative_branch` byte scan.
    ///
    /// This avoids false positives when a multi-byte instruction's ModR/M or
    /// immediate byte happens to fall in `0x70..=0x7F` (e.g. `66 83 79 18 6F`,
    /// `cmp word [rcx+0x18], 0x6F`), while refusing to patch any build whose
    /// bytes do not match verbatim.
    ///
    /// # Safety
    ///
    /// Same as [`Hook::install`], and `expected_prologue` must consist of whole
    /// position-independent instructions with no relative branches or RIP-relative
    /// memory operands.
    pub unsafe fn install_verified(
        name: &'static str,
        target: usize,
        detour: usize,
        expected_prologue: &[u8],
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(target != 0, "hook {name}: target is null");
        anyhow::ensure!(detour != 0, "hook {name}: detour is null");
        anyhow::ensure!(
            expected_prologue.len() >= JUMP_LEN,
            "hook {name}: a prologue of {} bytes cannot hold a {} byte jump",
            expected_prologue.len(),
            JUMP_LEN
        );
        let mut live = vec![0u8; expected_prologue.len()];
        anyhow::ensure!(
            crate::player::read_raw(target, &mut live),
            "hook {name}: target {target:#x} is not readable"
        );
        anyhow::ensure!(
            live == expected_prologue,
            "hook {name}: prologue at {target:#x} does not match expected build bytes"
        );
        // SAFETY: caller promises the covered bytes are position-independent and not running.
        let trampoline =
            unsafe { build_trampoline(name, expected_prologue, target + expected_prologue.len())? };
        // SAFETY: caller promises `target` starts a function and nothing is executing it.
        unsafe { patch(target, detour)? };
        let hook = Hook {
            name,
            target,
            detour,
            original: live,
            trampoline,
            installed: true,
        };
        INSTALLED.lock().unwrap_or_else(|e| e.into_inner()).push(Installed {
            name,
            target,
            detour,
        });
        tracing::info!(
            hook = name,
            target = format_args!("{target:#x}"),
            detour = format_args!("{detour:#x}"),
            prologue = expected_prologue.len(),
            "verified hook installed"
        );
        Ok(hook)
    }

    /// The address of the copy of the original prologue. Call it through the
    /// original's signature to run the function the hook replaced.
    pub fn trampoline(&self) -> usize {
        self.trampoline
    }

    /// The address that jumps to the detour.
    pub fn target(&self) -> usize {
        self.target
    }

    /// Where this hook sends the function.
    pub fn detour(&self) -> usize {
        self.detour
    }

    /// Puts the original bytes back and frees the trampoline. Dropping the
    /// hook does the same.
    pub fn uninstall(&mut self) {
        if !self.installed {
            return;
        }
        self.installed = false;
        INSTALLED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|h| h.target != self.target);
        // SAFETY: we wrote these bytes ourselves, over the same range.
        if let Err(e) = unsafe { write(self.target, &self.original) } {
            tracing::warn!(hook = self.name, error = %e, "hook not removed");
        }
        // SAFETY: allocated by `build_trampoline` and no longer reachable.
        unsafe { free(self.trampoline) };
        tracing::info!(hook = self.name, "hook removed");
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        self.uninstall();
    }
}

/// Where the first relative branch in `bytes` is, if any.
///
/// `E8`/`E9`/`EB`, the short and near conditional jumps, and the loop and
/// `jrcxz` forms. Copied into a trampoline, every one of them would target the
/// wrong place.
fn relative_branch(bytes: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0xFF {
            // An `FF`-group instruction: `jmp`/`call` through a register or a
            // memory operand. Its modrm byte can look like a short jump
            // (`FF E0` is `jmp rax`), so step over the whole instruction.
            i += ff_group_len(&bytes[i..]);
            continue;
        }
        let relative = matches!(b, 0xE0..=0xE3 | 0xE8 | 0xE9 | 0xEB | 0x70..=0x7F)
            || (b == 0x0F && bytes.get(i + 1).is_some_and(|n| (0x80..=0x8F).contains(n)));
        if relative {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// How long the `FF`-group instruction at the start of `bytes` is, at least one.
fn ff_group_len(bytes: &[u8]) -> usize {
    let Some(modrm) = bytes.get(1) else {
        return 1;
    };
    let (mode, rm) = (modrm >> 6, modrm & 7);
    let mut len = 2;
    if mode != 3 {
        if rm == 4 {
            len += 1; // SIB
        }
        if mode == 0 && rm == 5 {
            len += 4; // rip-relative
        }
    }
    len += match mode {
        1 => 1,
        2 => 4,
        _ => 0,
    };
    len
}

#[cfg(windows)]
mod sys {
    use super::JUMP_LEN;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        VirtualProtect,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    /// An absolute jump to `to`: `FF 25 00 00 00 00 <to>`, then the rest of the
    /// patch filled with `int3` so a stray entry cannot run the old prologue
    /// after a shorter jump.
    pub(super) fn jump(to: usize) -> [u8; JUMP_LEN] {
        let mut out = [0xCCu8; JUMP_LEN];
        out[0] = 0xFF;
        out[1] = 0x25;
        // bytes 2..6 are the zero displacement of the indirect jump
        out[2..6].copy_from_slice(&0u32.to_le_bytes());
        out[6..14].copy_from_slice(&(to as u64).to_le_bytes());
        out
    }

    pub(super) unsafe fn make_writable(address: usize, len: usize) -> anyhow::Result<u32> {
        let mut old = 0u32;
        // SAFETY: the caller promises the range is mapped.
        let ok = unsafe {
            VirtualProtect(
                address as *const _,
                len,
                PAGE_EXECUTE_READWRITE,
                &mut old as *mut u32,
            )
        };
        anyhow::ensure!(
            ok != 0,
            "VirtualProtect to writable at {address:#x} failed: {}",
            std::io::Error::last_os_error()
        );
        Ok(old)
    }

    pub(super) unsafe fn restore(address: usize, len: usize, old: u32) {
        let mut ignored = 0u32;
        // SAFETY: `old` came from `make_writable` for this same range.
        unsafe { VirtualProtect(address as *const _, len, old, &mut ignored as *mut u32) };
    }

    /// Copies `len` bytes to `address`, which must already be writable.
    pub(super) unsafe fn copy_in(address: usize, bytes: &[u8]) {
        // SAFETY: the caller made the range writable and it holds at least this
        // many bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len()) };
    }

    /// `dropped` page.
    pub(super) unsafe fn flush(address: usize, len: usize) {
        // SAFETY: flushing our own process's instruction cache for a range we
        // just wrote.
        unsafe { FlushInstructionCache(GetCurrentProcess(), address as *const _, len) };
    }

    pub(super) unsafe fn alloc_executable(len: usize) -> anyhow::Result<usize> {
        // SAFETY: a fresh allocation; the address is ours.
        let at = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                len,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        };
        anyhow::ensure!(
            !at.is_null(),
            "VirtualAlloc for a trampoline failed: {}",
            std::io::Error::last_os_error()
        );
        Ok(at as usize)
    }

    pub(super) unsafe fn free(address: usize) {
        if address != 0 {
            // SAFETY: allocated by `alloc_executable` in this process.
            unsafe { VirtualFree(address as *mut _, 0, MEM_RELEASE) };
        }
    }
}

/// A hook on a pointer the title calls through: one eight-byte slot in the
/// title's own import table.
///
/// The import table is the stable target. The loader has already written the
/// address of whatever answers each import, the title reads that slot on every
/// call, and the slot is in memory we did not write. Replacing it sends every
/// call to `detour`, which is expected to call [`ImportHook::original`] so the
/// title behaves as it did.
///
/// An eight-byte aligned store is atomic on x86-64, so a thread calling through
/// the slot sees either the old pointer or the new one, never half of each.
#[derive(Debug)]
pub struct ImportHook {
    name: &'static str,
    slot: usize,
    original: usize,
    detour: usize,
    installed: bool,
}

impl ImportHook {
    /// Points `slot` at `detour`, remembering what it pointed at.
    ///
    /// # Safety
    ///
    /// `slot` must be a live eight-byte pointer in this process that code we do
    /// not control calls through, and `detour` must have the signature of what
    /// the slot held.
    pub unsafe fn install(name: &'static str, slot: usize, detour: usize) -> anyhow::Result<Self> {
        anyhow::ensure!(name.len() > 0, "hook slot: no name");
        anyhow::ensure!(slot % std::mem::align_of::<usize>() == 0, "hook {name}: slot {slot:#x} is not pointer-aligned");
        // SAFETY: the caller promises a live eight-byte pointer.
        let original = unsafe { std::ptr::read_unaligned(slot as *const usize) };
        anyhow::ensure!(original != 0, "hook {name}: slot {slot:#x} holds null");
        anyhow::ensure!(detour != 0, "hook {name}: detour is null");
        anyhow::ensure!(
            original != detour,
            "hook {name}: slot {slot:#x} already points at the detour"
        );
        // SAFETY: the caller promises the slot is ours to write.
        unsafe { write(slot, &(detour as u64).to_le_bytes())? };
        let hook = ImportHook {
            name,
            slot,
            original,
            detour,
            installed: true,
        };
        INSTALLED.lock().unwrap_or_else(|e| e.into_inner()).push(Installed {
            name,
            target: slot,
            detour,
        });
        tracing::info!(hook = name, slot = format_args!("{slot:#x}"), original = format_args!("{original:#x}"), detour = format_args!("{detour:#x}"), "import slot hooked");
        Ok(hook)
    }

    /// What the slot pointed at before: call it to run the original.
    pub fn original(&self) -> usize {
        self.original
    }

    /// The slot's address, in the title's image.
    pub fn slot(&self) -> usize {
        self.slot
    }

    /// Puts the original pointer back.
    pub fn uninstall(&mut self) {
        if !self.installed {
            return;
        }
        self.installed = false;
        INSTALLED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|h| h.target != self.slot);
        // SAFETY: we wrote this pointer, and the caller's promises still hold.
        if let Err(e) = unsafe { write(self.slot, &(self.original as u64).to_le_bytes()) } {
            tracing::warn!(hook = self.name, error = %e, "import slot not restored");
        }
        tracing::info!(hook = self.name, "import slot restored");
    }
}

impl Drop for ImportHook {
    fn drop(&mut self) {
        self.uninstall();
    }
}

/// A page of executable code holding bytes we placed ourselves.
///
/// A hook needs a target; in a test, or in a mod that generates the code it
/// wants to hook, that target is ours. Dropping the page frees it, so a hook
/// into it must be dropped first.
#[derive(Debug)]
pub struct Code {
    at: usize,
    len: usize,
}

impl Code {
    /// Allocates a page and copies `bytes` into it.
    pub fn new(bytes: &[u8]) -> anyhow::Result<Self> {
        anyhow::ensure!(!bytes.is_empty(), "no code to place");
        // SAFETY: a fresh page, ours to write.
        let at = unsafe { alloc_executable(bytes.len())? };
        // SAFETY: the page is ours and at least `bytes.len()` long.
        unsafe { write_code(at, bytes) };
        Ok(Code {
            at,
            len: bytes.len(),
        })
    }

    /// The address of the first byte.
    pub fn address(&self) -> usize {
        self.at
    }

    /// How many bytes were copied.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the page is empty (never, for a page built by [`Code::new`]).
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Drop for Code {
    fn drop(&mut self) {
        // SAFETY: allocated by `Code::new`, and not reachable any more: a hook
        // into it must have been dropped first.
        unsafe { free(self.at) };
    }
}

#[cfg(windows)]
unsafe fn alloc_executable(len: usize) -> anyhow::Result<usize> {
    // SAFETY: a fresh allocation.
    unsafe { sys::alloc_executable(len) }
}

#[cfg(not(windows))]
unsafe fn alloc_executable(_len: usize) -> anyhow::Result<usize> {
    anyhow::bail!("hooks are only implemented for Windows")
}

#[cfg(windows)]
unsafe fn write_code(at: usize, bytes: &[u8]) {
    // SAFETY: the caller owns a page at least `bytes.len()` long.
    unsafe {
        sys::copy_in(at, bytes);
        sys::flush(at, bytes.len());
    }
}

#[cfg(not(windows))]
unsafe fn write_code(_at: usize, _bytes: &[u8]) {}

/// Writes `bytes` at `address`, temporarily making the page writable and
/// flushing the instruction cache.
#[cfg(windows)]
unsafe fn write(address: usize, bytes: &[u8]) -> anyhow::Result<()> {
    // SAFETY: the caller promises the range is mapped and at least this long.
    let old = unsafe { sys::make_writable(address, bytes.len())? };
    // SAFETY: writable now, and long enough.
    unsafe {
        sys::copy_in(address, bytes);
        sys::flush(address, bytes.len());
        sys::restore(address, bytes.len(), old);
    }
    Ok(())
}

/// Points `target` at `detour`.
#[cfg(windows)]
unsafe fn patch(target: usize, detour: usize) -> anyhow::Result<()> {
    // SAFETY: the caller promises `target` starts a function that is not
    // running.
    unsafe { write(target, &sys::jump(detour)) }
}

/// Allocates the trampoline: the original prologue, then a jump back to the
/// instruction after it.
#[cfg(windows)]
unsafe fn build_trampoline(
    name: &'static str,
    original: &[u8],
    resume: usize,
) -> anyhow::Result<usize> {
    let len = original.len().next_multiple_of(16) + JUMP_LEN;
    // SAFETY: a fresh page.
    let at = unsafe { sys::alloc_executable(len)? };
    // SAFETY: the page is ours, writable and long enough for both parts.
    unsafe {
        sys::copy_in(at, original);
        sys::copy_in(at + original.len(), &sys::jump(resume));
        sys::flush(at, len);
    }
    tracing::debug!(hook = name, trampoline = format_args!("{at:#x}"), "trampoline built");
    Ok(at)
}

#[cfg(windows)]
unsafe fn free(address: usize) {
    // SAFETY: allocated by `build_trampoline`.
    unsafe { sys::free(address) };
}

#[cfg(not(windows))]
unsafe fn write(_address: usize, _bytes: &[u8]) -> anyhow::Result<()> {
    anyhow::bail!("hooks are only implemented for Windows")
}

#[cfg(not(windows))]
unsafe fn patch(_target: usize, _detour: usize) -> anyhow::Result<()> {
    anyhow::bail!("hooks are only implemented for Windows")
}

#[cfg(not(windows))]
unsafe fn build_trampoline(
    _name: &'static str,
    _original: &[u8],
    _resume: usize,
) -> anyhow::Result<usize> {
    anyhow::bail!("hooks are only implemented for Windows")
}

#[cfg(not(windows))]
unsafe fn free(_address: usize) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wildcard_pattern_finds_the_instruction() {
        let haystack = [0x00u8, 0x48, 0x8B, 0x05, 0xEE, 0xEE, 0xEE, 0xEE, 0x48, 0x85, 0xC0];
        let pattern = Pattern::parse("48 8B 05 ? ? ? ? 48 85 C0").unwrap();
        let base = haystack.as_ptr() as usize;
        // SAFETY: our own array.
        let found = unsafe { pattern.find(base, haystack.len()) };
        assert_eq!(found, Some(base + 1));
    }

    #[test]
    fn a_pattern_that_is_not_there_is_none() {
        let haystack = [0x90u8; 64];
        let pattern = Pattern::parse("48 8B 05").unwrap();
        let base = haystack.as_ptr() as usize;
        // SAFETY: our own array.
        assert_eq!(unsafe { pattern.find(base, haystack.len()) }, None);
        let pattern = Pattern::parse("90 90 90").unwrap();
        // SAFETY: our own array.
        assert_eq!(unsafe { pattern.find(base, haystack.len()) }, Some(base));
    }

    #[test]
    fn a_bad_token_is_an_error_not_a_shorter_pattern() {
        assert!(Pattern::parse("48 8Z 05").is_err());
        assert!(Pattern::parse("488B05").is_err());
        assert!(Pattern::parse("").is_err());
    }

    #[test]
    fn relative_branches_in_a_prologue_are_refused() {
        assert_eq!(relative_branch(&[0x55, 0x48, 0x89, 0xE5, 0xE8]), Some(4));
        assert_eq!(relative_branch(&[0x74, 0x10]), Some(0));
        assert_eq!(relative_branch(&[0x0F, 0x84, 0x00, 0x00]), Some(0));
        assert_eq!(relative_branch(&[0x55, 0x48, 0x89, 0xE5, 0x90]), None);
    }

    #[test]
    fn an_indirect_jump_is_not_a_relative_branch() {
        // `mov rcx, imm64; mov rax, imm64; jmp rax`, the shape of an import stub.
        let mut stub = vec![0x48, 0xB9];
        stub.extend([0u8; 8]);
        stub.extend([0x48, 0xB8]);
        stub.extend([0u8; 8]);
        stub.extend([0xFF, 0xE0]);
        assert_eq!(stub.len(), 22);
        assert_eq!(relative_branch(&stub), None, "FF E0 is jmp rax, not a jump displacement");
        // And a rip-relative indirect jump skips its displacement bytes.
        assert_eq!(
            relative_branch(&[0xFF, 0x25, 0xE8, 0x00, 0x00, 0x00, 0x90]),
            None
        );
    }

    #[test]
    fn a_short_prologue_is_refused_before_anything_is_written() {
        // SAFETY: nothing is dereferenced: the length check comes first.
        let err = unsafe { Hook::install("short", 0x1000, 0x2000, 4) }.unwrap_err();
        assert!(format!("{err}").contains("cannot hold"));
    }

    /// `mov rax, rcx; add rax, 1`, seven nops, `ret`: fourteen bytes of whole
    /// instructions to replace, and nothing relative to move.
    const TARGET_CODE: [u8; 15] = [
        0x48, 0x8B, 0xC1, 0x48, 0x83, 0xC0, 0x01, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0xC3,
    ];

    static RAN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static TRAMPOLINE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    extern "system" fn detour(x: u64) -> u64 {
        RAN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let at = TRAMPOLINE.load(std::sync::atomic::Ordering::SeqCst);
        // SAFETY: set from `Hook::trampoline` for this exact function.
        let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(at) };
        original(x) + 1000
    }

    #[test]
    fn a_real_hook_runs_the_detour_and_its_trampoline_runs_the_original() {
        use std::sync::atomic::Ordering;
        let code = Code::new(&TARGET_CODE).unwrap();
        // SAFETY: our own bytes, with the signature the code implements.
        let target: extern "system" fn(u64) -> u64 =
            unsafe { std::mem::transmute(code.address()) };
        assert_eq!(target(20), 21, "the original adds one");
        // SAFETY: our own code, which no other thread runs.
        let hook = unsafe {
            Hook::install("test_target", code.address(), detour as *const () as usize, JUMP_LEN).unwrap()
        };
        TRAMPOLINE.store(hook.trampoline(), Ordering::SeqCst);
        assert_eq!(
            target(20),
            1021,
            "the detour ran, called the trampoline and added its own 1000"
        );
        assert_eq!(RAN.load(Ordering::SeqCst), 1);
        // SAFETY: the trampoline is the target's first instructions.
        let original: extern "system" fn(u64) -> u64 =
            unsafe { std::mem::transmute(hook.trampoline()) };
        assert_eq!(original(20), 21, "the trampoline is the original function");
        // SAFETY: readable for the length of the page.
        let patched = unsafe { std::slice::from_raw_parts(code.address() as *const u8, JUMP_LEN) };
        assert_eq!(&patched[..2], &[0xFF, 0x25], "an absolute indirect jump");
        drop(hook);
        assert_eq!(target(20), 21, "the original bytes are back");
    }

    #[test]
    fn verified_hook_accepts_exact_bytes_and_refuses_mismatch() {
        let code = Code::new(&TARGET_CODE).unwrap();
        let wrong = [0x90u8; JUMP_LEN];
        // SAFETY: our own buffer; mismatch refuses before writing.
        let err = unsafe {
            Hook::install_verified("mismatch", code.address(), detour as *const () as usize, &wrong)
        }
        .unwrap_err();
        assert!(format!("{err}").contains("does not match"));

        // SAFETY: our own code buffer; exact prologue matches TARGET_CODE[..14].
        let hook = unsafe {
            Hook::install_verified(
                "exact",
                code.address(),
                detour as *const () as usize,
                &TARGET_CODE[..JUMP_LEN],
            )
            .unwrap()
        };
        let original: extern "system" fn(u64) -> u64 =
            unsafe { std::mem::transmute(hook.trampoline()) };
        assert_eq!(original(41), 42);
        drop(hook);
    }
}
