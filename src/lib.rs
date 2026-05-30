//! # mimalloc-rs
//!
//! A Rust wrapper for mimalloc v3.3.2 with custom memory sources.
//!
//! This crate provides a high-performance allocator backed by externally managed
//! memory regions. It implements [`allocator_api2::alloc::Allocator`] and is
//! thread-safe (`Send + Sync`).
//!
//! ## Usage
//!
//! Implement the [`MemorySource`] trait to provide memory regions, then create
//! a [`MiMalloc`] allocator:
//!
//! ```ignore
//! let alloc = MiMalloc::new(my_source, 64 * 1024 * 1024)?; // 64 MiB initial
//! let ptr = allocator_api2::alloc::Allocator::allocate(&alloc, layout)?;
//! ```

mod allocator;
mod ffi;
mod source;

pub use allocator::{Error, MiMalloc};
pub use source::MemorySource;

/// Re-export allocator-api2 types for convenience.
pub use allocator_api2::alloc::{AllocError, Allocator};

