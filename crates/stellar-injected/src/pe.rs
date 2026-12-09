//! An executable file as the loader would map it at its preferred base: the `Memory` of the
//! offline tools and tests (the locators read code through it exactly as they read the game).

use crate::memory::Memory;

struct Section {
    rva: u32,
    virtual_size: u32,
    raw_offset: u32,
    raw_size: u32,
}

pub struct PeFile {
    data: Vec<u8>,
    pub image_base: u64,
    size_of_image: u32,
    sections: Vec<Section>,
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}
fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    d.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
}

impl PeFile {
    /// A PE32+ file; `Err` for anything else (an ELF build, for example).
    pub fn parse(data: Vec<u8>) -> Result<PeFile, String> {
        if data.get(0..2) != Some(b"MZ") {
            return Err(if data.get(0..4) == Some(b"\x7fELF") { "an ELF file, not PE".into() } else { "not a PE file".into() });
        }
        let pe = u32_at(&data, 0x3c).ok_or("truncated")? as usize;
        if data.get(pe..pe + 4) != Some(b"PE\0\0") {
            return Err("no PE signature".into());
        }
        let coff = pe + 4;
        let sections_n = u16_at(&data, coff + 2).ok_or("truncated")? as usize;
        let optional_size = u16_at(&data, coff + 16).ok_or("truncated")? as usize;
        let opt = coff + 20;
        if u16_at(&data, opt) != Some(0x20b) {
            return Err("not PE32+".into());
        }
        let image_base = u64_at(&data, opt + 24).ok_or("truncated")?;
        let size_of_image = u32_at(&data, opt + 56).ok_or("truncated")?;
        let mut sections = Vec::with_capacity(sections_n);
        let table = opt + optional_size;
        for i in 0..sections_n {
            let s = table + i * 40;
            sections.push(Section {
                virtual_size: u32_at(&data, s + 8).ok_or("truncated")?,
                rva: u32_at(&data, s + 12).ok_or("truncated")?,
                raw_size: u32_at(&data, s + 16).ok_or("truncated")?,
                raw_offset: u32_at(&data, s + 20).ok_or("truncated")?,
            });
        }
        Ok(PeFile { data, image_base, size_of_image, sections })
    }

    pub fn open(path: &std::path::Path) -> Result<PeFile, String> {
        let data = std::fs::read(path).map_err(|e| format!("{}: {}", path.display(), e))?;
        PeFile::parse(data).map_err(|e| format!("{}: {}", path.display(), e))
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The byte at an RVA as mapped (0 past a section's raw data), or `None` outside the image.
    fn byte_at(&self, rva: u32) -> Option<u8> {
        if rva >= self.size_of_image {
            return None;
        }
        for s in &self.sections {
            let span = s.virtual_size.max(s.raw_size);
            if rva >= s.rva && rva - s.rva < span {
                let off = rva - s.rva;
                return Some(if off < s.raw_size { *self.data.get((s.raw_offset + off) as usize)? } else { 0 });
            }
        }
        // the headers
        (rva < 0x1000).then(|| self.data.get(rva as usize).copied().unwrap_or(0))
    }
}

impl Memory for PeFile {
    fn read(&self, address: u64, out: &mut [u8]) -> bool {
        let Some(start) = address.checked_sub(self.image_base) else { return false };
        for (i, b) in out.iter_mut().enumerate() {
            let rva = start + i as u64;
            match u32::try_from(rva).ok().and_then(|r| self.byte_at(r)) {
                Some(v) => *b = v,
                None => return false,
            }
        }
        true
    }
}
