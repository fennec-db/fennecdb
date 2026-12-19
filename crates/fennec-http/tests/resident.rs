//! `/_metrics`' resident memory, `fennec_process_resident_memory_bytes`,
//! is the process's own as the system counts it: a block the process was
//! handed and never wrote to leaves it where it was, the same block written
//! grows it by about its size, and the block given back takes that off
//! again. A binary of its own: another test's allocations would move what
//! this one reads. The cgroup's two families are declared in every scrape,
//! sampled only in a cgroup v2.

// The block is mapped of the system, not allocated: a test's own calls.
#![allow(unsafe_code)]

use fennec_core::prelude::*;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// The block, large beside what a server's threads and a scrape allocate.
const BLOCK: usize = 128 << 20;

/// [`BLOCK`] bytes of memory mapped of the system and never yet written,
/// so no page of it is resident -- not allocated: an allocator may zero a
/// block it hands out, and keeps one given back for the next (macOS's did,
/// the gauge unmoved after a free), so neither step would be the
/// process's own.
struct Block(*mut u8);

#[cfg(unix)]
mod sys {
    use super::BLOCK;
    use std::ffi::c_void;

    extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            off: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }

    const PROT_READ_WRITE: i32 = 3;
    /// `MAP_PRIVATE | MAP_ANONYMOUS`.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const ANONYMOUS: i32 = 0x02 | 0x20;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const ANONYMOUS: i32 = 0x02 | 0x1000;

    pub fn map() -> *mut u8 {
        // SAFETY: a new private anonymous mapping, at an address the system
        // picks; nothing of ours is passed.
        let p = unsafe {
            mmap(
                std::ptr::null_mut(),
                BLOCK,
                PROT_READ_WRITE,
                ANONYMOUS,
                -1,
                0,
            )
        };
        assert!(p as isize != -1, "mmap failed");
        p.cast()
    }

    /// # Safety
    /// `p` is what [`map`] gave, never read after.
    pub unsafe fn unmap(p: *mut u8) -> bool {
        // SAFETY: the mapping `map` made, whole, which the caller reads no
        // more.
        unsafe { munmap(p.cast(), BLOCK) == 0 }
    }
}

#[cfg(windows)]
mod sys {
    use super::BLOCK;
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn VirtualAlloc(addr: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
        fn VirtualFree(addr: *mut c_void, size: usize, kind: u32) -> i32;
    }

    const MEM_COMMIT_RESERVE: u32 = 0x1000 | 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;

    pub fn map() -> *mut u8 {
        // SAFETY: a new committed region, at an address the system picks;
        // nothing of ours is passed.
        let p = unsafe {
            VirtualAlloc(
                std::ptr::null_mut(),
                BLOCK,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
        };
        assert!(!p.is_null(), "VirtualAlloc failed");
        p.cast()
    }

    /// # Safety
    /// `p` is what [`map`] gave, never read after.
    pub unsafe fn unmap(p: *mut u8) -> bool {
        // SAFETY: the region `map` made, released whole (size 0, as
        // `MEM_RELEASE` asks), which the caller reads no more.
        unsafe { VirtualFree(p.cast(), 0, MEM_RELEASE) != 0 }
    }
}

impl Block {
    fn map() -> Block {
        Block(sys::map())
    }

    /// A byte of every page written.
    fn write(&mut self) {
        for at in (0..BLOCK).step_by(4096) {
            // SAFETY: `at` is inside the block, mapped writable and ours
            // alone until it is dropped.
            unsafe { self.0.add(at).write_volatile(1) };
        }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: the block's own mapping, which nothing reads after.
        assert!(
            unsafe { sys::unmap(self.0) },
            "the block was not given back"
        );
    }
}

/// A scrape of the server on `port`, over a connection of its own.
fn scrape(port: u16) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(b"GET /_metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 200 "), "{out}");
    out
}

/// The resident gauge's sample.
fn resident(port: u16) -> u64 {
    let text = scrape(port);
    text.lines()
        .find_map(|l| l.strip_prefix("fennec_process_resident_memory_bytes "))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no resident gauge in {text}"))
}

#[test]
fn the_resident_gauge_follows_the_pages_the_process_wrote() {
    let server = Server::new(
        Arc::new(RwLock::new(Database::new())),
        Config {
            addr: "127.0.0.1:0".into(),
            ..Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });

    let text = scrape(port);
    for family in [
        "fennec_cgroup_memory_bytes",
        "fennec_cgroup_memory_limit_bytes",
    ] {
        assert!(
            text.contains(&format!("\n# TYPE {family} gauge\n")),
            "{family} is not declared: {text}"
        );
    }
    let before = resident(port);
    // The test binary and a server's threads: more than a few pages, less
    // than the machine.
    assert!(before > 1 << 20 && before < 1 << 40, "{before}");

    let mut block = Block::map();
    let asked = resident(port);
    assert!(
        asked < before + BLOCK as u64 / 4,
        "a block never written counted resident: {before} then {asked}"
    );

    block.write();
    let written = resident(port);
    assert!(
        written >= asked + BLOCK as u64 * 3 / 4,
        "{BLOCK} bytes written grew the gauge from {asked} to {written}"
    );

    drop(block);
    let given_back = resident(port);
    assert!(
        given_back + BLOCK as u64 * 3 / 4 <= written,
        "{BLOCK} bytes given back left the gauge at {given_back}, from {written}"
    );
}
