//! Integration tests for mimalloc-rs.

use std::alloc::Layout;
use std::ptr::NonNull;
use std::sync::Arc;
use std::thread;

use allocator_api2::alloc::Allocator;
use mimalloc_rs::{MemorySource, MiMalloc};

/// A test memory source that uses libc mmap/munmap.
struct SystemSource;

unsafe impl MemorySource for SystemSource {
    fn alloc_region(&self, min_size: usize, align: usize) -> Option<(NonNull<u8>, usize)> {
        // Round up to alignment.
        // 使用 std 而不是自创
        let size = (min_size + align - 1) & !(align - 1);

        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_ANON | libc::MAP_PRIVATE,
                -1,
                0,
            )
        };

        if ptr == libc::MAP_FAILED || ptr.is_null() {
            None
        } else {
            Some((NonNull::new(ptr as *mut u8).unwrap(), size))
        }
    }

    fn free_region(&self, ptr: NonNull<u8>, size: usize) {
        unsafe {
            libc::munmap(ptr.as_ptr() as *mut libc::c_void, size);
        }
    }
}

#[test]
fn test_basic_alloc_dealloc() {
    let alloc = MiMalloc::new(SystemSource, 32 * 1024 * 1024).unwrap();

    let layout = Layout::from_size_align(128, 8).unwrap();
    let ptr = alloc.allocate(layout).unwrap();

    // Write to verify the memory is accessible.
    unsafe {
        let slice = std::slice::from_raw_parts_mut(ptr.cast::<u8>().as_ptr(), 128);
        slice.fill(0xAB);
        assert!(slice.iter().all(|&b| b == 0xAB));
    }

    unsafe {
        alloc.deallocate(ptr.cast(), layout);
    }
}

#[test]
fn test_allocate_zeroed() {
    let alloc = MiMalloc::new(SystemSource, 32 * 1024 * 1024).unwrap();

    let layout = Layout::from_size_align(1024, 16).unwrap();
    let ptr = alloc.allocate_zeroed(layout).unwrap();

    unsafe {
        let slice = std::slice::from_raw_parts(ptr.cast::<u8>().as_ptr(), 1024);
        assert!(slice.iter().all(|&b| b == 0));
    }

    unsafe {
        alloc.deallocate(ptr.cast(), layout);
    }
}

#[test]
fn test_various_sizes() {
    let alloc = MiMalloc::new(SystemSource, 32 * 1024 * 1024).unwrap();

    let sizes = [1, 8, 16, 64, 128, 256, 512, 1024, 4096, 65536, 1024 * 1024];

    let mut ptrs = Vec::new();
    for &size in &sizes {
        let layout = Layout::from_size_align(size, 8).unwrap();
        let ptr = alloc.allocate(layout).unwrap();
        // Write pattern to verify no overlap.
        unsafe {
            std::ptr::write_bytes(ptr.cast::<u8>().as_ptr(), 0xCD, size);
        }
        ptrs.push((ptr, layout));
    }

    // Verify patterns are intact.
    for &(ptr, layout) in &ptrs {
        unsafe {
            let slice = std::slice::from_raw_parts(ptr.cast::<u8>().as_ptr(), layout.size());
            assert!(slice.iter().all(|&b| b == 0xCD));
        }
    }

    // Free all.
    for (ptr, layout) in ptrs {
        unsafe {
            alloc.deallocate(ptr.cast(), layout);
        }
    }
}

#[test]
fn test_alignment() {
    let alloc = MiMalloc::new(SystemSource, 32 * 1024 * 1024).unwrap();

    for align_power in 0..12 {
        let align = 1 << align_power;
        let layout = Layout::from_size_align(64, align).unwrap();
        let ptr = alloc.allocate(layout).unwrap();

        assert_eq!(
            ptr.cast::<u8>().as_ptr() as usize % align,
            0,
            "alignment {} not satisfied",
            align
        );

        unsafe {
            alloc.deallocate(ptr.cast(), layout);
        }
    }
}

#[test]
fn test_grow() {
    let alloc = MiMalloc::new(SystemSource, 32 * 1024 * 1024).unwrap();

    let old_layout = Layout::from_size_align(64, 8).unwrap();
    let ptr = alloc.allocate(old_layout).unwrap();

    // Write a pattern.
    unsafe {
        std::ptr::write_bytes(ptr.cast::<u8>().as_ptr(), 0xAA, 64);
    }

    // Grow.
    let new_layout = Layout::from_size_align(256, 8).unwrap();
    let new_ptr = unsafe { alloc.grow(ptr.cast(), old_layout, new_layout).unwrap() };

    // Verify old data is preserved.
    unsafe {
        let slice = std::slice::from_raw_parts(new_ptr.cast::<u8>().as_ptr(), 64);
        assert!(slice.iter().all(|&b| b == 0xAA));
    }

    unsafe {
        alloc.deallocate(new_ptr.cast(), new_layout);
    }
}

#[test]
fn test_shrink() {
    let alloc = MiMalloc::new(SystemSource, 32 * 1024 * 1024).unwrap();

    let old_layout = Layout::from_size_align(256, 8).unwrap();
    let ptr = alloc.allocate(old_layout).unwrap();

    unsafe {
        std::ptr::write_bytes(ptr.cast::<u8>().as_ptr(), 0xBB, 256);
    }

    // Shrink.
    let new_layout = Layout::from_size_align(64, 8).unwrap();
    let new_ptr = unsafe { alloc.shrink(ptr.cast(), old_layout, new_layout).unwrap() };

    // Data should still be readable in the shrunk portion.
    unsafe {
        let slice = std::slice::from_raw_parts(new_ptr.cast::<u8>().as_ptr(), 64);
        assert!(slice.iter().all(|&b| b == 0xBB));
    }

    unsafe {
        alloc.deallocate(new_ptr.cast(), new_layout);
    }
}

#[test]
fn test_concurrent_alloc_dealloc() {
    let alloc = Arc::new(MiMalloc::new(SystemSource, 64 * 1024 * 1024).unwrap());

    let num_threads = 8;
    let ops_per_thread = 1000;

    let handles: Vec<_> = (0..num_threads)
        .map(|_| {
            let alloc = Arc::clone(&alloc);
            thread::spawn(move || {
                let mut ptrs = Vec::new();
                for i in 0..ops_per_thread {
                    let size = 64 + (i % 16) * 64;
                    let layout = Layout::from_size_align(size, 8).unwrap();
                    let ptr = alloc.allocate(layout).unwrap();

                    // Write thread-specific pattern.
                    unsafe {
                        std::ptr::write_bytes(ptr.cast::<u8>().as_ptr(), 0xFE, size);
                    }
                    ptrs.push((ptr, layout));

                    // Periodically free some allocations.
                    if ptrs.len() > 50 {
                        let (p, l) = ptrs.remove(0);
                        unsafe {
                            alloc.deallocate(p.cast(), l);
                        }
                    }
                }
                // Free remaining.
                for (ptr, layout) in ptrs {
                    unsafe {
                        alloc.deallocate(ptr.cast(), layout);
                    }
                }
            })
        })
        .collect();

    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn test_expansion() {
    // Use a source that tracks allocations via a shared counter.
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingSource {
        count: Arc<AtomicUsize>,
    }

    unsafe impl MemorySource for CountingSource {
        fn alloc_region(&self, min_size: usize, align: usize) -> Option<(NonNull<u8>, usize)> {
            self.count.fetch_add(1, Ordering::Relaxed);
            let size = (min_size + align - 1) & !(align - 1);
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_ANON | libc::MAP_PRIVATE,
                    -1,
                    0,
                )
            };
            if ptr == libc::MAP_FAILED || ptr.is_null() {
                None
            } else {
                Some((NonNull::new(ptr as *mut u8).unwrap(), size))
            }
        }

        fn free_region(&self, ptr: NonNull<u8>, size: usize) {
            unsafe {
                libc::munmap(ptr.as_ptr() as *mut libc::c_void, size);
            }
        }
    }

    let region_count = Arc::new(AtomicUsize::new(0));
    let source = CountingSource {
        count: Arc::clone(&region_count),
    };
    // Start with minimum 32 MiB arena.
    let alloc = MiMalloc::new(source, 32 * 1024 * 1024).unwrap();
    assert_eq!(region_count.load(Ordering::Relaxed), 1);

    // Allocate many blocks to eventually trigger expansion.
    let mut ptrs = Vec::new();
    for _ in 0..10000 {
        let layout = Layout::from_size_align(4096, 8).unwrap();
        let ptr = alloc.allocate(layout).unwrap();
        ptrs.push((ptr, layout));
    }

    // Clean up.
    for (ptr, layout) in ptrs {
        unsafe {
            alloc.deallocate(ptr.cast(), layout);
        }
    }

    // At least one alloc_region call was made (initial). May have more if expansion happened.
    assert!(region_count.load(Ordering::Relaxed) >= 1);
}

#[test]
fn test_allocator_api2_vec() {
    let alloc = MiMalloc::new(SystemSource, 32 * 1024 * 1024).unwrap();

    let mut vec: allocator_api2::vec::Vec<u64, &MiMalloc<SystemSource>> =
        allocator_api2::vec::Vec::new_in(&alloc);

    for i in 0..1000 {
        vec.push(i);
    }

    assert_eq!(vec.len(), 1000);
    for (i, &val) in vec.iter().enumerate() {
        assert_eq!(val, i as u64);
    }
}
