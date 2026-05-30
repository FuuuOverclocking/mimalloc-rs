//! The `MemorySource` trait for providing external memory to the allocator.

use core::ptr::NonNull;

/// A source of memory regions for the allocator.
///
/// Implementations provide large memory blocks (arenas) that mimalloc will
/// manage for fine-grained sub-allocations. In the virtio-uring use case,
/// this maps to remote mmap/munmap operations on the guest process.
///
/// # Safety
///
/// Implementors must guarantee:
/// - Memory returned by `alloc_region` is valid for reads and writes for the
///   entire returned size.
/// - Memory remains valid and accessible until `free_region` is called with
///   the same pointer and size.
/// - The implementation is safe to call from multiple threads concurrently.
pub unsafe trait MemorySource: Send + Sync {
    /// Allocate a memory region of at least `min_size` bytes, aligned to `align`.
    ///
    /// Returns `(pointer, actual_size)` where `actual_size >= min_size`.
    ///
    /// - `align` will be at least 64 KiB (mimalloc's arena slice alignment).
    /// - `min_size` will be at least 32 MiB (mimalloc's minimum arena size).
    ///
    /// Returns `None` if the memory source is exhausted.
    fn alloc_region(&self, min_size: usize, align: usize) -> Option<(NonNull<u8>, usize)>;

    /// Free a previously allocated region.
    ///
    /// `ptr` and `size` are exactly as returned by a prior `alloc_region` call.
    fn free_region(&self, ptr: NonNull<u8>, size: usize);
}
