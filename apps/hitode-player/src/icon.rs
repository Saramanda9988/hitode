//! Rebuild an ICO file from the first icon group in a Windows executable.

use objc2::{AnyThread, rc::Retained};
use objc2_app_kit::NSImage;
use objc2_foundation::{NSData, NSString};
use std::{collections::BTreeMap, path::Path};

fn bytes_at(bytes: &[u8], offset: usize, size: usize) -> Option<&[u8]> {
    bytes.get(offset..offset.checked_add(size)?)
}

fn word(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes_at(bytes, offset, 2)?.try_into().ok()?,
    ))
}

fn dword(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes_at(bytes, offset, 4)?.try_into().ok()?,
    ))
}

// Both ends of the RVA range must be backed by the same section's raw data.
fn rva_to_offset(file: &[u8], sections: &[u8], rva: u32, size: u32) -> Option<usize> {
    rva.checked_add(size)?;
    for section in sections.as_chunks::<40>().0 {
        let Some(delta) = rva.checked_sub(dword(section, 12)?) else {
            continue;
        };
        let raw_size = dword(section, 16)?;
        let virtual_size = dword(section, 8)?;
        let mapped_size = if virtual_size == 0 {
            raw_size
        } else {
            raw_size.min(virtual_size)
        };
        if delta < mapped_size && size <= mapped_size - delta {
            let start = dword(section, 20)? as usize;
            bytes_at(file, start, raw_size as usize)?;
            return start.checked_add(delta as usize);
        }
    }
    None
}

const DIRECTORY: u32 = 1 << 31;

struct Resources<'a> {
    file: &'a [u8],
    sections: &'a [u8],
    directory: &'a [u8],
}

impl<'a> Resources<'a> {
    fn parse(file: &'a [u8]) -> Option<Self> {
        if file.get(..2)? != b"MZ" {
            return None;
        }
        let pe = file.get(dword(file, 0x3c)? as usize..)?;
        if pe.get(..4)? != b"PE\0\0" {
            return None;
        }
        let section_count = usize::from(word(pe, 6)?);
        let optional_size = usize::from(word(pe, 20)?);
        let optional = bytes_at(pe, 24, optional_size)?;
        let directories = match word(optional, 0)? {
            0x10b => 96,
            0x20b => 112,
            _ => return None,
        };
        if dword(optional, directories - 4)? <= 2 {
            return None;
        }
        let rva = dword(optional, directories + 16)?;
        let size = dword(optional, directories + 20)?;
        if rva == 0 || size == 0 {
            return None;
        }
        let sections = bytes_at(pe, 24 + optional_size, section_count.checked_mul(40)?)?;
        let offset = rva_to_offset(file, sections, rva, size)?;
        Some(Self {
            file,
            sections,
            directory: bytes_at(file, offset, size as usize)?,
        })
    }

    fn entries(&self, offset: u32) -> Option<&'a [[u8; 8]]> {
        let dir = self.directory.get(offset as usize..)?;
        let count = usize::from(word(dir, 12)?) + usize::from(word(dir, 14)?);
        Some(bytes_at(dir, 16, count.checked_mul(8)?)?.as_chunks::<8>().0)
    }

    fn children(&self, entry: &[u8]) -> Option<&'a [[u8; 8]]> {
        let target = dword(entry, 4)?;
        if target & DIRECTORY == 0 {
            return None;
        }
        self.entries(target & !DIRECTORY)
    }

    fn of_type(&self, id: u32) -> Option<&'a [[u8; 8]]> {
        let entry = self
            .entries(0)?
            .iter()
            .find(|entry| dword(entry.as_slice(), 0) == Some(id))?;
        self.children(entry)
    }

    fn first_language_data(&self, entry: &[u8]) -> Option<&'a [u8]> {
        let language = self.children(entry)?.first()?;
        let target = dword(language, 4)?;
        if target & DIRECTORY != 0 {
            return None;
        }
        let data = bytes_at(self.directory, target as usize, 16)?;
        let size = dword(data, 4)?;
        if size == 0 {
            return None;
        }
        let offset = rva_to_offset(self.file, self.sections, dword(data, 0)?, size)?;
        bytes_at(self.file, offset, size as usize)
    }
}

pub fn extract_pe_ico(pe_bytes: &[u8]) -> Option<Vec<u8>> {
    let resources = Resources::parse(pe_bytes)?;
    let group = resources.first_language_data(resources.of_type(14)?.first()?)?;
    if word(group, 0)? != 0 || word(group, 2)? != 1 {
        return None;
    }
    let count = usize::from(word(group, 4)?);
    let entries = bytes_at(group, 6, count.checked_mul(14)?)?;
    let mut icons = BTreeMap::new();
    for entry in resources.of_type(3)? {
        // Group entries reference integer resource IDs, never named resources.
        if let Ok(id) = u16::try_from(dword(entry, 0)?) {
            icons.insert(id, resources.first_language_data(entry)?);
        }
    }

    let mut resolved = Vec::new();
    let mut payload_size = 0u32;
    for entry in entries.as_chunks::<14>().0 {
        if entry[3] != 0 {
            return None;
        }
        if let Some(&image) = icons.get(&word(entry, 12)?) {
            payload_size = payload_size.checked_add(u32::try_from(image.len()).ok()?)?;
            resolved.push((&entry[..8], image));
        }
    }
    let count = u16::try_from(resolved.len()).ok()?;
    if count == 0 {
        return None;
    }
    let mut offset = 6 + 16 * u32::from(count);
    let mut ico = Vec::new();
    ico.try_reserve_exact(offset.checked_add(payload_size)? as usize)
        .ok()?;
    ico.extend_from_slice(&[0, 0, 1, 0]);
    ico.extend_from_slice(&count.to_le_bytes());
    for &(fields, image) in &resolved {
        let size = u32::try_from(image.len()).ok()?;
        ico.extend_from_slice(fields);
        ico.extend_from_slice(&size.to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset = offset.checked_add(size)?;
    }
    for (_, image) in resolved {
        ico.extend_from_slice(image);
    }
    Some(ico)
}

pub fn load_dock_icon(exe: &Path, fallback: Option<&Path>) -> Option<Retained<NSImage>> {
    let embedded = std::fs::read(exe)
        .ok()
        .and_then(|bytes| extract_pe_ico(&bytes));
    if let Some(ico) = embedded {
        let data = NSData::with_bytes(&ico);
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data).filter(|i| i.isValid())
        {
            return Some(image);
        }
    }
    let path = NSString::from_str(&fallback?.to_string_lossy());
    NSImage::initWithContentsOfFile(NSImage::alloc(), &path).filter(|i| i.isValid())
}

#[cfg(test)]
mod tests {
    use super::extract_pe_ico;

    const PE: usize = 0x80;
    const OPTIONAL: usize = PE + 24;
    const ROOT: usize = 0x210;
    const ROOT_RVA: u32 = 0x1010;
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    const DIRECTORY: u32 = 0x8000_0000;

    fn put16(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn directory(bytes: &mut [u8], at: usize, entries: &[(u32, u32)]) {
        put16(bytes, at + 14, entries.len() as u16);
        for (i, &(id, target)) in entries.iter().enumerate() {
            put32(bytes, at + 16 + 8 * i, id);
            put32(bytes, at + 20 + 8 * i, target);
        }
    }

    fn fixture(plus: bool) -> Vec<u8> {
        let mut file = vec![0; 0x400];
        file[..2].copy_from_slice(b"MZ");
        put32(&mut file, 0x3c, PE as u32);
        file[PE..PE + 4].copy_from_slice(b"PE\0\0");
        let (machine, magic, directories) = if plus {
            (0x8664, 0x20b, 112)
        } else {
            (0x14c, 0x10b, 96)
        };
        let optional_size = directories + 16 * 8;
        put16(&mut file, PE + 4, machine);
        put16(&mut file, PE + 6, 1);
        put16(&mut file, PE + 20, optional_size as u16);
        put16(&mut file, OPTIONAL, magic);
        put32(&mut file, OPTIONAL + directories - 4, 16);
        put32(&mut file, OPTIONAL + directories + 16, ROOT_RVA);
        put32(&mut file, OPTIONAL + directories + 20, 272);
        let section = OPTIONAL + optional_size;
        file[section..section + 5].copy_from_slice(b".rsrc");
        for (offset, value) in [(8, 0x200), (12, 0x1000), (16, 0x200), (20, 0x200)] {
            put32(&mut file, section + offset, value);
        }

        let rsrc = &mut file[ROOT..];
        directory(rsrc, 0, &[(3, DIRECTORY | 32), (14, DIRECTORY | 64)]);
        directory(rsrc, 32, &[(7, DIRECTORY | 88), (8, DIRECTORY | 112)]);
        directory(rsrc, 64, &[(1, DIRECTORY | 136)]);
        for (lang, data, payload, size) in
            [(88, 160, 256, 8), (112, 176, 264, 8), (136, 192, 208, 48)]
        {
            directory(rsrc, lang, &[(0x409, data as u32)]);
            put32(rsrc, data, ROOT_RVA + payload);
            put32(rsrc, data + 4, size);
        }

        put16(rsrc, 210, 1);
        put16(rsrc, 212, 3);
        // The group specifies the image order. ID 9 is absent.
        for (at, width, id) in [(214, 32, 8), (228, 48, 9), (242, 16, 7)] {
            rsrc[at..at + 8].copy_from_slice(&[width, width, 0, 0, 1, 0, 32, 0]);
            put32(rsrc, at + 8, 99); // ICO lengths come from the actual payloads.
            put16(rsrc, at + 12, id);
        }
        rsrc[256..264].copy_from_slice(PNG);
        rsrc[264..272].copy_from_slice(b"\x28\0\0\0\x20\0\0\0");
        file
    }

    #[test]
    fn reconstructs_ico_with_resolved_images_in_group_order() {
        let mut expected = vec![
            0, 0, 1, 0, 2, 0, 32, 32, 0, 0, 1, 0, 32, 0, 8, 0, 0, 0, 38, 0, 0, 0, 16, 16, 0, 0, 1,
            0, 32, 0, 8, 0, 0, 0, 46, 0, 0, 0,
        ];
        expected.extend_from_slice(b"\x28\0\0\0\x20\0\0\0");
        expected.extend_from_slice(PNG);
        for plus in [false, true] {
            assert_eq!(
                extract_pe_ico(&fixture(plus)).as_deref(),
                Some(expected.as_slice())
            );
        }
    }

    #[test]
    fn rejects_truncation_at_every_required_byte() {
        let file = fixture(false);
        for end in 0..file.len() {
            assert_eq!(extract_pe_ico(&file[..end]), None, "length {end}");
        }
    }

    #[test]
    fn rejects_invalid_headers_directories_and_payload_extents() {
        for (at, value) in [
            (0, 0),
            (0x3c, u32::MAX),
            (PE, 0),
            (PE + 20, 116),
            (OPTIONAL, 0),
            (OPTIONAL + 92, 2),
            (OPTIONAL + 112, u32::MAX),
            (OPTIONAL + 116, 31),
            (OPTIONAL + 224 + 8, 32),
            (ROOT + 12, u32::MAX),
            (ROOT + 28, 64),
            (ROOT + 84, u32::MAX),
            (ROOT + 156, DIRECTORY | 192),
            (ROOT + 160, ROOT_RVA + 0x1ef),
            (ROOT + 164, u32::MAX),
            (ROOT + 196, 47),
            (ROOT + 208, 1),
            (ROOT + 212, 0),
            (ROOT + 214 + 3, 1),
        ] {
            let mut file = fixture(false);
            put32(&mut file, at, value);
            assert_eq!(extract_pe_ico(&file), None, "field at {at:#x}");
        }
    }
}
