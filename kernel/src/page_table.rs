//! Helpers for splitting the kernel's identity-mapped 2 MiB page entries.

const PAGE_SIZE: u64 = 4096;
const PAGE_PRESENT: u64 = 1;
const PAGE_WRITABLE: u64 = 1 << 1;
const PAGE_SIZE_FLAG: u64 = 1 << 7;
const LARGE_PAGE_ADDRESS_MASK: u64 = 0x000f_ffff_ffe0_0000;

/// Derive one supervisor 4 KiB leaf from an identity-mapped 2 MiB leaf.
pub fn split_large_page_entry(large_entry: u64, page_index: usize) -> Option<u64> {
    if page_index >= 512
        || large_entry & (PAGE_PRESENT | PAGE_SIZE_FLAG) != PAGE_PRESENT | PAGE_SIZE_FLAG
    {
        return None;
    }
    let base = large_entry & LARGE_PAGE_ADDRESS_MASK;
    let flags = large_entry & (PAGE_PRESENT | PAGE_WRITABLE);
    Some((base + page_index as u64 * PAGE_SIZE) | flags)
}

#[cfg(test)]
mod tests {
    use super::{PAGE_PRESENT, PAGE_SIZE_FLAG, PAGE_WRITABLE, split_large_page_entry};

    #[test]
    fn splits_large_page_into_supervisor_identity_leaves() {
        let large = 0x1220_0000 | PAGE_PRESENT | PAGE_WRITABLE | PAGE_SIZE_FLAG;
        assert_eq!(
            split_large_page_entry(large, 0),
            Some(large & !PAGE_SIZE_FLAG)
        );
        assert_eq!(
            split_large_page_entry(large, 511),
            Some(0x123f_f000 | PAGE_PRESENT | PAGE_WRITABLE)
        );
        assert_eq!(split_large_page_entry(large, 512), None);
        assert_eq!(split_large_page_entry(PAGE_PRESENT, 0), None);
        assert_eq!(
            split_large_page_entry(large | (1 << 2), 0),
            Some(large & !PAGE_SIZE_FLAG)
        );
    }
}
