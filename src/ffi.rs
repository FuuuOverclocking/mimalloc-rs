//! Raw FFI bindings to mimalloc C library.
//!
//! Only the subset needed for arena-based allocation with custom memory sources.

#![allow(non_camel_case_types, dead_code)]

use core::ffi::c_void;

/// Opaque heap type.
pub enum mi_heap_t {}

/// Arena identifier (opaque pointer).
pub type mi_arena_id_t = *mut c_void;

/// mimalloc option enum. We only define the variants we need.
/// The numeric values must match the C enum order in mimalloc.h.
#[repr(C)]
pub enum mi_option_t {
    mi_option_show_errors = 0,
    mi_option_show_stats = 1,
    mi_option_verbose = 2,
    mi_option_deprecated_eager_commit = 3,
    mi_option_arena_eager_commit = 4,
    mi_option_purge_decommits = 5,
    mi_option_allow_large_os_pages = 6,
    mi_option_reserve_huge_os_pages = 7,
    mi_option_reserve_huge_os_pages_at = 8,
    mi_option_reserve_os_memory = 9,
    mi_option_deprecated_segment_cache = 10,
    mi_option_deprecated_page_reset = 11,
    mi_option_deprecated_abandoned_page_purge = 12,
    mi_option_deprecated_segment_reset = 13,
    mi_option_deprecated_eager_commit_delay = 14,
    mi_option_purge_delay = 15,
    mi_option_use_numa_nodes = 16,
    mi_option_disallow_os_alloc = 17,
}

extern "C" {
    /// Register externally managed memory as a mimalloc arena.
    pub fn mi_manage_os_memory_ex(
        start: *mut u8,
        size: usize,
        is_committed: bool,
        is_pinned: bool,
        is_zero: bool,
        numa_node: i32,
        exclusive: bool,
        arena_id: *mut mi_arena_id_t,
    ) -> bool;

    /// Create a heap that only allocates in the specified arena.
    pub fn mi_heap_new_in_arena(arena_id: mi_arena_id_t) -> *mut mi_heap_t;

    /// Destroy a heap and free all its live allocations.
    pub fn mi_heap_destroy(heap: *mut mi_heap_t);

    /// Allocate `size` bytes aligned to `alignment` from a specific heap.
    /// Thread-safe in mimalloc v3.
    pub fn mi_heap_malloc_aligned(
        heap: *mut mi_heap_t,
        size: usize,
        alignment: usize,
    ) -> *mut c_void;

    /// Allocate zeroed memory aligned to `alignment` from a specific heap.
    pub fn mi_heap_zalloc_aligned(
        heap: *mut mi_heap_t,
        size: usize,
        alignment: usize,
    ) -> *mut c_void;

    /// Free a previously allocated pointer. Thread-safe, works from any thread.
    pub fn mi_free(p: *mut c_void);

    /// Return the usable size of an allocated block.
    pub fn mi_usable_size(p: *const c_void) -> usize;

    /// Set a mimalloc option value.
    pub fn mi_option_set(option: mi_option_t, value: i64);

    /// Initialize the mimalloc process state (usually called automatically).
    pub fn mi_process_init();
}
