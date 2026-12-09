//! Checked reads of the game's memory (was `stellar.read` and the LuaJIT FFI).
//!
//! Every locator reads through `Memory`, so the same code runs in the game (`Process`: this
//! process, unmapped memory is `None`, never a crash) and outside it on an executable file
//! (`pe::PeFile`: the file mapped by its sections at its preferred base). That is how the
//! locators are tested on every build without running the game.

pub trait Memory {
    /// Fills `out` from `address`; false if any byte of it cannot be read.
    fn read(&self, address: u64, out: &mut [u8]) -> bool;

    fn bytes(&self, address: u64, size: usize) -> Option<Vec<u8>> {
        let mut v = vec![0u8; size];
        self.read(address, &mut v).then_some(v)
    }

    fn u8(&self, address: u64) -> Option<u8> {
        let mut b = [0u8; 1];
        self.read(address, &mut b).then_some(b[0])
    }

    fn u32(&self, address: u64) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read(address, &mut b).then(|| u32::from_le_bytes(b))
    }

    fn i32(&self, address: u64) -> Option<i32> {
        self.u32(address).map(|v| v as i32)
    }

    fn u64(&self, address: u64) -> Option<u64> {
        let mut b = [0u8; 8];
        self.read(address, &mut b).then(|| u64::from_le_bytes(b))
    }

    /// The address a 32-bit displacement at `at` refers to, relative to `next` (the end of its
    /// instruction): `code.relative` of the Lua.
    fn relative(&self, at: u64, next: u64) -> Option<u64> {
        self.i32(at).map(|d| next.wrapping_add(d as i64 as u64))
    }
}

/// This process's memory (in the game).
#[cfg(windows)]
pub struct Process;

#[cfg(windows)]
impl Memory for Process {
    fn read(&self, address: u64, out: &mut [u8]) -> bool {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        if out.is_empty() {
            return true;
        }
        let mut read = 0usize;
        // SAFETY: ReadProcessMemory checks the source range; `out` is ours
        let ok = unsafe {
            ReadProcessMemory(GetCurrentProcess(), address as usize as *const _, out.as_mut_ptr().cast(), out.len(), &mut read)
        };
        ok != 0 && read == out.len()
    }
}
