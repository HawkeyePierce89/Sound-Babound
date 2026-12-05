//! The atomics, orderings and fences of the ring's publication protocol.
//!
//! The ring takes every atomic type, ordering and fence from here, so the
//! loom model check (`--cfg loom`) runs the unchanged protocol code on loom's
//! atomics and the normal build on std's.
//!
//! Which case holds: loom 0.7 models `fence(Acquire)`, `fence(Release)` and
//! Relaxed loads and stores the way the protocol relies on. Its source
//! (`rt/atomic.rs`, `rt/synchronize.rs`) shows a release fence recording the
//! thread's causality as its released view, which every later store, Relaxed
//! included, carries; an acquire fence joins the views of every store the
//! thread has already read; and a Relaxed load may read any store of the
//! object's history that coherence allows, so stale values are explored.
//! `ring::loom_tests::litmus_*` checks this: message passing through a Relaxed
//! payload store, `fence(Release)`, a Relaxed flag store, and a Relaxed flag
//! load followed by `fence(Acquire)` on the reading side never reads a stale
//! payload, while the same test without the fences finds the stale read. So the
//! loom build uses exactly the std build's Relaxed orderings and fences, and
//! the model check covers the fence argument too. (Loom's documented gaps,
//! `SeqCst` accesses treated as `AcqRel` and no load buffering, do not touch
//! the protocol: it uses no `SeqCst` access, and its argument rests only on
//! fence-to-fence and release-to-acquire synchronization.)

#[cfg(loom)]
pub(crate) use loom::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, fence};
#[cfg(not(loom))]
pub(crate) use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, fence};

pub(crate) use std::sync::atomic::Ordering;

/// Loads of the ring's sample payload.
pub(crate) const PAYLOAD_LOAD: Ordering = Ordering::Relaxed;
/// Stores of the ring's sample payload.
pub(crate) const PAYLOAD_STORE: Ordering = Ordering::Relaxed;
/// Loads of the range descriptor's `gen`, `start` and `end`.
pub(crate) const DESC_LOAD: Ordering = Ordering::Relaxed;
/// Stores of the range descriptor's `gen`, `start` and `end`, and of the odd
/// `seq` that opens a publication.
pub(crate) const DESC_STORE: Ordering = Ordering::Relaxed;

/// `fence(Acquire)`.
#[inline(always)]
pub(crate) fn fence_acquire() {
    fence(Ordering::Acquire);
}

/// `fence(Release)`.
#[inline(always)]
pub(crate) fn fence_release() {
    fence(Ordering::Release);
}
