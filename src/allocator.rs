//! The main `MiMalloc` allocator struct and `allocator_api2::Allocator` implementation.

use core::ffi::c_void;
use core::ptr::{self, NonNull};
use std::alloc::Layout;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex, Once};

use allocator_api2::alloc::AllocError;

use crate::ffi::{self, mi_arena_id_t, mi_heap_t};
use crate::source::MemorySource;

/// Minimum arena size required by mimalloc (32 MiB on 64-bit).
const MI_ARENA_MIN_SIZE: usize = 32 * 1024 * 1024;

/// Minimum arena alignment required by mimalloc (64 KiB on 64-bit).
const MI_ARENA_SLICE_ALIGN: usize = 64 * 1024;

/// Errors that can occur during allocator construction or expansion.
#[derive(Debug)]
pub enum Error {
    /// The memory source failed to provide a region.
    SourceExhausted,
    /// mimalloc refused to register the arena (alignment/size violation).
    ArenaRegistrationFailed,
    /// mimalloc failed to create a heap for the arena.
    HeapCreationFailed,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::SourceExhausted => write!(f, "memory source exhausted"),
            Error::ArenaRegistrationFailed => write!(f, "mimalloc arena registration failed"),
            Error::HeapCreationFailed => write!(f, "mimalloc heap creation failed"),
        }
    }
}

impl std::error::Error for Error {}

/// A high-performance allocator backed by custom memory regions.
///
/// `MiMalloc<S>` uses mimalloc's exclusive arenas and first-class heaps to manage
/// fine-grained sub-allocations within externally provided memory. The memory source
/// `S` provides large regions (>= 32 MiB); mimalloc handles the rest.
///
/// Thread-safe: all allocation and deallocation methods can be called concurrently
/// from any thread without external synchronization.
///
/// Cloneable via `Arc` sharing - all clones share the same underlying allocator state.
pub struct MiMalloc<S: MemorySource> {
    inner: Arc<Inner<S>>,
}

impl<S: MemorySource> Clone for MiMalloc<S> {
    fn clone(&self) -> Self {
        MiMalloc {
            inner: Arc::clone(&self.inner),
        }
    }
}

struct Inner<S: MemorySource> {
    source: S,
    /// Fast-path: atomic pointer to the most recently created heap.
    primary_heap: AtomicPtr<mi_heap_t>,
    /// Slow-path: mutex protects arena/heap expansion and stores all state for cleanup.
    state: Mutex<State>,
}

struct State {
    heaps: Vec<*mut mi_heap_t>,
    regions: Vec<(NonNull<u8>, usize)>,
}

// Safety: mi_heap_t in mimalloc v3 is documented as thread-safe for allocation.
// "Heaps: first-class. Can allocate from any thread (and be free'd from any thread)"
// The raw pointers in State are only accessed under the Mutex or via atomic ops.
unsafe impl<S: MemorySource> Send for Inner<S> {}
unsafe impl<S: MemorySource> Sync for Inner<S> {}

static INIT: Once = Once::new();

/// Ensure mimalloc is initialized (idempotent).
fn ensure_init() {
    INIT.call_once(|| {
        unsafe {
            ffi::mi_process_init();
        }
    });
}

impl<S: MemorySource> MiMalloc<S> {
    /// Create a new allocator with an initial region from the source.
    ///
    /// `initial_size` specifies the minimum size of the first arena. It will be
    /// rounded up to at least 32 MiB. The source's `alloc_region` is called once
    /// during construction.
    pub fn new(source: S, initial_size: usize) -> Result<Self, Error> {
        ensure_init();

        let size = initial_size.max(MI_ARENA_MIN_SIZE);
        let (ptr, actual_size) = source
            .alloc_region(size, MI_ARENA_SLICE_ALIGN)
            .ok_or(Error::SourceExhausted)?;

        let heap = register_arena_and_create_heap(ptr.as_ptr(), actual_size)?;

        let state = State {
            heaps: vec![heap],
            regions: vec![(ptr, actual_size)],
        };

        Ok(MiMalloc {
            inner: Arc::new(Inner {
                source,
                primary_heap: AtomicPtr::new(heap),
                state: Mutex::new(state),
            }),
        })
    }

    /// Manually register an existing memory region as a new arena.
    ///
    /// The region must be at least 32 MiB and aligned to 64 KiB.
    pub fn add_region(&self, ptr: NonNull<u8>, size: usize) -> Result<(), Error> {
        let heap = register_arena_and_create_heap(ptr.as_ptr(), size)?;

        let mut state = self.inner.state.lock().unwrap();
        state.heaps.push(heap);
        state.regions.push((ptr, size));
        self.inner.primary_heap.store(heap, Ordering::Release);

        Ok(())
    }

    /// Consume the allocator and return all registered regions.
    ///
    /// Destroys all heaps (invalidating all live allocations) and returns the
    /// region pointers so the caller can free them. This is only safe to call
    /// when no other references to allocated memory exist.
    ///
    /// # Safety
    ///
    /// - All pointers previously allocated from this allocator become invalid.
    /// - The caller must ensure no other clones of this allocator exist (this
    ///   will panic if the `Arc` has other strong references).
    /// - Regions should only be freed after `mi_process_done()` has been called,
    ///   or during process teardown.
    pub unsafe fn into_regions(self) -> (S, Vec<(NonNull<u8>, usize)>) {
        // Use ManuallyDrop to prevent the Drop impl from running.
        let this = std::mem::ManuallyDrop::new(self);
        // Safety: we're consuming `this` and won't drop it.
        let inner_arc = ptr::read(&this.inner);
        let inner = Arc::try_unwrap(inner_arc)
            .unwrap_or_else(|_| panic!("into_regions called with outstanding Arc references"));

        let mut state = inner.state.into_inner().unwrap();

        // Destroy all heaps.
        for &heap in state.heaps.iter() {
            ffi::mi_heap_destroy(heap);
        }
        state.heaps.clear();

        let regions = std::mem::take(&mut state.regions);
        (inner.source, regions)
    }

    /// Attempt allocation from the primary heap (fast path, no lock).
    #[inline]
    fn try_alloc(&self, size: usize, align: usize) -> *mut c_void {
        let heap = self.inner.primary_heap.load(Ordering::Acquire);
        unsafe { ffi::mi_heap_malloc_aligned(heap, size, align) }
    }

    /// Attempt allocation from the primary heap, zeroed (fast path, no lock).
    #[inline]
    fn try_alloc_zeroed(&self, size: usize, align: usize) -> *mut c_void {
        let heap = self.inner.primary_heap.load(Ordering::Acquire);
        unsafe { ffi::mi_heap_zalloc_aligned(heap, size, align) }
    }

    /// Slow path: try all heaps, then expand if needed.
    fn alloc_slow(&self, size: usize, align: usize, zeroed: bool) -> *mut c_void {
        let mut state = self.inner.state.lock().unwrap();

        // Retry all existing heaps (another thread may have expanded).
        for &heap in state.heaps.iter() {
            let p = if zeroed {
                unsafe { ffi::mi_heap_zalloc_aligned(heap, size, align) }
            } else {
                unsafe { ffi::mi_heap_malloc_aligned(heap, size, align) }
            };
            if !p.is_null() {
                return p;
            }
        }

        // All heaps exhausted - expand.
        let request_size = MI_ARENA_MIN_SIZE.max(size * 2);
        let (region_ptr, region_size) = match self
            .inner
            .source
            .alloc_region(request_size, MI_ARENA_SLICE_ALIGN)
        {
            Some(r) => r,
            None => return ptr::null_mut(),
        };

        let heap = match register_arena_and_create_heap(region_ptr.as_ptr(), region_size) {
            Ok(h) => h,
            Err(_) => {
                // Registration failed - free the region back.
                self.inner.source.free_region(region_ptr, region_size);
                return ptr::null_mut();
            }
        };

        state.heaps.push(heap);
        state.regions.push((region_ptr, region_size));
        self.inner.primary_heap.store(heap, Ordering::Release);

        // Retry with the new heap.
        if zeroed {
            unsafe { ffi::mi_heap_zalloc_aligned(heap, size, align) }
        } else {
            unsafe { ffi::mi_heap_malloc_aligned(heap, size, align) }
        }
    }

    /// Allocate memory with the given layout.
    fn allocate_impl(&self, layout: Layout, zeroed: bool) -> Result<NonNull<[u8]>, AllocError> {
        let size = layout.size();
        let align = layout.align();

        // Handle zero-sized allocations.
        if size == 0 {
            let p = if zeroed {
                self.try_alloc_zeroed(1, align)
            } else {
                self.try_alloc(1, align)
            };
            if p.is_null() {
                let p = self.alloc_slow(1, align, zeroed);
                if p.is_null() {
                    return Err(AllocError);
                }
                let usable = unsafe { ffi::mi_usable_size(p) };
                return Ok(non_null_slice(p as *mut u8, usable));
            }
            let usable = unsafe { ffi::mi_usable_size(p) };
            return Ok(non_null_slice(p as *mut u8, usable));
        }

        // Fast path.
        let p = if zeroed {
            self.try_alloc_zeroed(size, align)
        } else {
            self.try_alloc(size, align)
        };

        if !p.is_null() {
            let usable = unsafe { ffi::mi_usable_size(p) };
            return Ok(non_null_slice(p as *mut u8, usable));
        }

        // Slow path.
        let p = self.alloc_slow(size, align, zeroed);
        if p.is_null() {
            return Err(AllocError);
        }
        let usable = unsafe { ffi::mi_usable_size(p) };
        Ok(non_null_slice(p as *mut u8, usable))
    }
}

impl<S: MemorySource> Drop for MiMalloc<S> {
    fn drop(&mut self) {
        // Only clean up if we hold the last Arc reference.
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            let state = inner.state.get_mut().unwrap();

            // Destroy all heaps (frees all live allocations within them).
            for &heap in state.heaps.iter() {
                unsafe {
                    ffi::mi_heap_destroy(heap);
                }
            }

            // NOTE: We intentionally do NOT free regions here.
            // Once registered with mimalloc, arena memory is referenced by
            // mimalloc's global state (page-map, arena list). The process-exit
            // destructor may still access this memory. Freeing it here would
            // cause a use-after-free crash during process exit.
            //
            // For the typical use case (guest memory for virtio-uring), the
            // memory lifetime is tied to the guest process which outlives this
            // allocator. Use `into_regions()` to reclaim region ownership if
            // you need explicit cleanup after `mi_process_done()`.

            state.heaps.clear();
            state.regions.clear();
        }
    }
}

// --- allocator_api2::Allocator implementation ---

unsafe impl<S: MemorySource> allocator_api2::alloc::Allocator for MiMalloc<S> {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        self.allocate_impl(layout, false)
    }

    fn allocate_zeroed(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        self.allocate_impl(layout, true)
    }

    unsafe fn deallocate(&self, ptr: NonNull<u8>, _layout: Layout) {
        ffi::mi_free(ptr.as_ptr() as *mut c_void);
    }

    unsafe fn grow(
        &self,
        ptr: NonNull<u8>,
        old_layout: Layout,
        new_layout: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        debug_assert!(new_layout.size() >= old_layout.size());

        // Check if the existing allocation already has enough usable space.
        let usable = ffi::mi_usable_size(ptr.as_ptr() as *const c_void);
        if usable >= new_layout.size() {
            return Ok(non_null_slice(ptr.as_ptr(), usable));
        }

        // Allocate new block, copy, free old.
        let new_ptr = self.allocate_impl(new_layout, false)?;
        ptr::copy_nonoverlapping(
            ptr.as_ptr(),
            new_ptr.cast::<u8>().as_ptr(),
            old_layout.size(),
        );
        ffi::mi_free(ptr.as_ptr() as *mut c_void);

        Ok(new_ptr)
    }

    unsafe fn grow_zeroed(
        &self,
        ptr: NonNull<u8>,
        old_layout: Layout,
        new_layout: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        debug_assert!(new_layout.size() >= old_layout.size());

        let usable = ffi::mi_usable_size(ptr.as_ptr() as *const c_void);
        if usable >= new_layout.size() {
            // Zero the newly exposed bytes.
            let old_size = old_layout.size();
            ptr.as_ptr().add(old_size).write_bytes(0, usable - old_size);
            return Ok(non_null_slice(ptr.as_ptr(), usable));
        }

        // Allocate zeroed, copy old data.
        let new_ptr = self.allocate_impl(new_layout, true)?;
        ptr::copy_nonoverlapping(
            ptr.as_ptr(),
            new_ptr.cast::<u8>().as_ptr(),
            old_layout.size(),
        );
        ffi::mi_free(ptr.as_ptr() as *mut c_void);

        Ok(new_ptr)
    }

    unsafe fn shrink(
        &self,
        ptr: NonNull<u8>,
        _old_layout: Layout,
        new_layout: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        // mimalloc doesn't release partial blocks. The pointer remains valid
        // and usable_size >= new_layout.size(), so just return it.
        let usable = ffi::mi_usable_size(ptr.as_ptr() as *const c_void);
        let reported_size = usable.min(new_layout.size().max(1));
        Ok(non_null_slice(ptr.as_ptr(), reported_size))
    }
}

// --- Helper functions ---

/// Register a memory region as an exclusive mimalloc arena and create a heap for it.
fn register_arena_and_create_heap(ptr: *mut u8, size: usize) -> Result<*mut mi_heap_t, Error> {
    let mut arena_id: mi_arena_id_t = ptr::null_mut();

    let ok = unsafe {
        ffi::mi_manage_os_memory_ex(
            ptr,
            size,
            true,  // is_committed: memory is ready to use
            true,  // is_pinned: don't decommit (guest memory is expensive to manage)
            false, // is_zero: not guaranteed to be zeroed
            -1,    // numa_node: no preference
            true,  // exclusive: only our heap uses this arena
            &mut arena_id,
        )
    };

    if !ok {
        return Err(Error::ArenaRegistrationFailed);
    }

    let heap = unsafe { ffi::mi_heap_new_in_arena(arena_id) };
    if heap.is_null() {
        return Err(Error::HeapCreationFailed);
    }

    Ok(heap)
}

/// Construct a `NonNull<[u8]>` from a raw pointer and length.
#[inline]
fn non_null_slice(ptr: *mut u8, len: usize) -> NonNull<[u8]> {
    let slice = ptr::slice_from_raw_parts_mut(ptr, len);
    // Safety: ptr came from mi_heap_malloc which returns non-null on success.
    unsafe { NonNull::new_unchecked(slice) }
}
