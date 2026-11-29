//! A locked, coalescing free-list heap for the early kernel.
use core::{
    alloc::{GlobalAlloc, Layout},
    cell::UnsafeCell,
    hint::spin_loop,
    mem::{align_of, size_of},
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

#[repr(C)]
struct FreeNode {
    size: usize,
    next: *mut FreeNode,
}

#[repr(C)]
struct AllocationHeader {
    start: usize,
    size: usize,
}

struct HeapState {
    start: usize,
    end: usize,
    free_head: *mut FreeNode,
    initialized: bool,
}

impl HeapState {
    const fn new() -> Self {
        Self {
            start: 0,
            end: 0,
            free_head: ptr::null_mut(),
            initialized: false,
        }
    }

    unsafe fn initialize(&mut self, start: *mut u8, size: usize) -> Result<(), HeapInitError> {
        if start.is_null() {
            return Err(HeapInitError::NullRegion);
        }
        let raw_start = start as usize;
        let aligned_start =
            align_up(raw_start, align_of::<FreeNode>()).ok_or(HeapInitError::InvalidRegion)?;
        let raw_end = raw_start
            .checked_add(size)
            .ok_or(HeapInitError::InvalidRegion)?;
        let end = raw_end & !(align_of::<FreeNode>() - 1);
        if end <= aligned_start || end - aligned_start < size_of::<FreeNode>() {
            return Err(HeapInitError::InvalidRegion);
        }

        self.start = aligned_start;
        self.end = end;
        self.free_head = aligned_start as *mut FreeNode;
        self.initialized = true;
        // SAFETY: the caller provides a writable region of `size` bytes; bounds were checked.
        unsafe {
            ptr::write(
                self.free_head,
                FreeNode {
                    size: end - aligned_start,
                    next: ptr::null_mut(),
                },
            );
        }
        Ok(())
    }

    unsafe fn allocate(&mut self, layout: Layout) -> *mut u8 {
        if self.free_head.is_null() {
            return ptr::null_mut();
        }
        let alignment = layout.align().max(align_of::<AllocationHeader>());
        let payload_size = layout.size().max(1);
        let mut previous = ptr::null_mut();
        let mut current = self.free_head;

        while !current.is_null() {
            // SAFETY: every free-list pointer is initialized within the owned heap region.
            let (block_start, block_size, next) =
                unsafe { (current as usize, (*current).size, (*current).next) };
            let Some(block_end) = block_start.checked_add(block_size) else {
                return ptr::null_mut();
            };
            let Some(payload) = block_start
                .checked_add(size_of::<AllocationHeader>())
                .and_then(|address| align_up(address, alignment))
            else {
                previous = current;
                current = next;
                continue;
            };
            let header = payload - size_of::<AllocationHeader>();
            let Some(request_end) = payload.checked_add(payload_size) else {
                previous = current;
                current = next;
                continue;
            };
            if request_end > block_end {
                previous = current;
                current = next;
                continue;
            }

            let prefix_size = header - block_start;
            let keep_prefix = prefix_size >= size_of::<FreeNode>();
            let allocation_start = if keep_prefix { header } else { block_start };
            let suffix_start = align_up(request_end, align_of::<FreeNode>());
            let allocation_end = match suffix_start {
                Some(suffix)
                    if suffix <= block_end && block_end - suffix >= size_of::<FreeNode>() =>
                {
                    suffix
                }
                _ => block_end,
            };
            let keep_suffix = allocation_end < block_end;

            // SAFETY: current and the computed split addresses are inside the free extent.
            unsafe {
                if keep_prefix {
                    (*current).size = prefix_size;
                    if keep_suffix {
                        let suffix = allocation_end as *mut FreeNode;
                        ptr::write(
                            suffix,
                            FreeNode {
                                size: block_end - allocation_end,
                                next,
                            },
                        );
                        (*current).next = suffix;
                    } else {
                        (*current).next = next;
                    }
                } else if keep_suffix {
                    let suffix = allocation_end as *mut FreeNode;
                    ptr::write(
                        suffix,
                        FreeNode {
                            size: block_end - allocation_end,
                            next,
                        },
                    );
                    if previous.is_null() {
                        self.free_head = suffix;
                    } else {
                        (*previous).next = suffix;
                    }
                } else if previous.is_null() {
                    self.free_head = next;
                } else {
                    (*previous).next = next;
                }
                ptr::write(
                    header as *mut AllocationHeader,
                    AllocationHeader {
                        start: allocation_start,
                        size: allocation_end - allocation_start,
                    },
                );
            }
            return payload as *mut u8;
        }
        ptr::null_mut()
    }

    unsafe fn deallocate(&mut self, pointer: *mut u8) {
        if pointer.is_null() {
            return;
        }
        let header_address = (pointer as usize).wrapping_sub(size_of::<AllocationHeader>());
        if header_address < self.start || header_address >= self.end {
            return;
        }
        // SAFETY: GlobalAlloc requires a pointer previously returned by this allocator.
        let allocation = unsafe { ptr::read(header_address as *const AllocationHeader) };
        let Some(allocation_end) = allocation.start.checked_add(allocation.size) else {
            return;
        };
        if allocation.start < self.start
            || allocation_end > self.end
            || allocation.size < size_of::<FreeNode>()
        {
            return;
        }

        let mut previous: *mut FreeNode = ptr::null_mut();
        let mut current = self.free_head;
        while !current.is_null() && (current as usize) < allocation.start {
            previous = current;
            // SAFETY: current is an initialized node in this heap's free list.
            current = unsafe { (*current).next };
        }

        let inserted = allocation.start as *mut FreeNode;
        // SAFETY: allocation start is aligned and its extent is large enough for a node.
        unsafe {
            ptr::write(
                inserted,
                FreeNode {
                    size: allocation.size,
                    next: current,
                },
            );
            if previous.is_null() {
                self.free_head = inserted;
            } else {
                (*previous).next = inserted;
            }

            if !current.is_null() && inserted as usize + (*inserted).size == current as usize {
                (*inserted).size += (*current).size;
                (*inserted).next = (*current).next;
            }
            if !previous.is_null() && previous as usize + (*previous).size == inserted as usize {
                (*previous).size += (*inserted).size;
                (*previous).next = (*inserted).next;
            }
        }
    }
}

/// Errors from initializing the heap arena.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeapInitError {
    NullRegion,
    InvalidRegion,
    AlreadyInitialized,
}

/// A spin-locked global allocator backed by a caller-provided contiguous region.
pub struct LockedHeap {
    locked: AtomicBool,
    state: UnsafeCell<HeapState>,
}

// SAFETY: access to the mutable state is serialized by the `locked` flag.
unsafe impl Sync for LockedHeap {}

impl LockedHeap {
    pub const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
            state: UnsafeCell::new(HeapState::new()),
        }
    }

    /// Initialize the allocator over a writable contiguous memory region.
    ///
    /// # Safety
    /// The region must remain exclusively owned by this heap for its lifetime.
    pub unsafe fn initialize(&self, start: *mut u8, size: usize) -> Result<(), HeapInitError> {
        let _guard = self.acquire();
        // SAFETY: the lock provides exclusive access to the heap state.
        let state = unsafe { &mut *self.state.get() };
        if state.initialized {
            return Err(HeapInitError::AlreadyInitialized);
        }
        // SAFETY: the caller guarantees the region's validity and exclusivity.
        unsafe { state.initialize(start, size) }
    }

    fn acquire(&self) -> HeapGuard<'_> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            spin_loop();
        }
        HeapGuard(&self.locked)
    }
}

impl Default for LockedHeap {
    fn default() -> Self {
        Self::new()
    }
}

struct HeapGuard<'a>(&'a AtomicBool);

impl Drop for HeapGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _guard = self.acquire();
        // SAFETY: the guard provides exclusive access to the heap state.
        let state = unsafe { &mut *self.state.get() };
        // SAFETY: heap metadata and arena are private to this allocator.
        unsafe { state.allocate(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, _layout: Layout) {
        let _guard = self.acquire();
        // SAFETY: the guard provides exclusive access to the heap state.
        let state = unsafe { &mut *self.state.get() };
        // SAFETY: GlobalAlloc's caller must pass a live pointer from this allocator.
        unsafe { state.deallocate(pointer) };
    }
}

const fn align_up(address: usize, alignment: usize) -> Option<usize> {
    let Some(masked) = address.checked_add(alignment - 1) else {
        return None;
    };
    Some(masked & !(alignment - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(64))]
    struct TestArena([u8; 4096]);

    #[test]
    fn honors_alignment_and_reuses_freed_space() {
        let mut arena = TestArena([0; 4096]);
        let heap = LockedHeap::new();
        // SAFETY: the stack arena remains alive and is exclusively used in this test.
        unsafe {
            heap.initialize(arena.0.as_mut_ptr(), arena.0.len())
                .unwrap()
        };
        let layout = Layout::from_size_align(128, 64).unwrap();
        // SAFETY: the test heap has enough free space.
        let first = unsafe { GlobalAlloc::alloc(&heap, layout) };
        assert!(!first.is_null());
        assert_eq!(first as usize % 64, 0);
        // SAFETY: first was returned by this heap with the matching layout.
        unsafe { GlobalAlloc::dealloc(&heap, first, layout) };
        // SAFETY: freeing restored the initial free extent.
        let second = unsafe { GlobalAlloc::alloc(&heap, layout) };
        assert_eq!(second, first);
    }

    #[test]
    fn coalesces_adjacent_freed_blocks() {
        let mut arena = TestArena([0; 4096]);
        let heap = LockedHeap::new();
        // SAFETY: the stack arena remains alive and is exclusively used in this test.
        unsafe {
            heap.initialize(arena.0.as_mut_ptr(), arena.0.len())
                .unwrap()
        };
        let layout = Layout::from_size_align(512, 16).unwrap();
        // SAFETY: both allocations fit in the arena.
        let first = unsafe { GlobalAlloc::alloc(&heap, layout) };
        // SAFETY: both allocations fit in the arena.
        let second = unsafe { GlobalAlloc::alloc(&heap, layout) };
        assert!(!first.is_null() && !second.is_null());
        // SAFETY: these pointers were returned by the allocator with this layout.
        unsafe {
            GlobalAlloc::dealloc(&heap, second, layout);
            GlobalAlloc::dealloc(&heap, first, layout);
        }
        let large = Layout::from_size_align(4000, 8).unwrap();
        // SAFETY: adjacent frees should have coalesced into the original arena.
        let combined = unsafe { GlobalAlloc::alloc(&heap, large) };
        assert!(!combined.is_null());
    }

    #[test]
    fn rejects_invalid_or_oversized_requests() {
        let mut arena = TestArena([0; 4096]);
        let heap = LockedHeap::new();
        // SAFETY: the stack arena remains alive and is exclusively used in this test.
        unsafe {
            heap.initialize(arena.0.as_mut_ptr(), arena.0.len())
                .unwrap()
        };
        let layout = Layout::from_size_align(8192, 8).unwrap();
        // SAFETY: alloc returns null for requests larger than the arena.
        assert!(unsafe { GlobalAlloc::alloc(&heap, layout) }.is_null());
    }

    #[test]
    fn cannot_reinitialize_even_when_all_heap_space_is_allocated() {
        let mut arena = TestArena([0; 4096]);
        let mut other = TestArena([0; 4096]);
        let heap = LockedHeap::new();
        // SAFETY: both test arenas remain live for this test.
        unsafe {
            heap.initialize(arena.0.as_mut_ptr(), arena.0.len())
                .unwrap()
        };
        let layout = Layout::from_size_align(4070, 8).unwrap();
        // SAFETY: this request fits the arena and consumes its whole free extent.
        assert!(!unsafe { GlobalAlloc::alloc(&heap, layout) }.is_null());
        // SAFETY: initialization state is protected by the heap lock.
        assert_eq!(
            unsafe { heap.initialize(other.0.as_mut_ptr(), other.0.len()) },
            Err(HeapInitError::AlreadyInitialized)
        );
    }
}
