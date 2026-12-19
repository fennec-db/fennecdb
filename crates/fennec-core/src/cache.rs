//! What memory the system has for a file's pages: the page cache a mapped
//! database reads its documents through ([`room`]).
//!
//! fennecdb keeps no cache of its own: a document is read where it lies in
//! the mapped file, and the kernel decides which of the file's pages stay
//! in memory. Every page holding a live record is one the reads need, and
//! an update leaves the version it replaced dead where it was -- with
//! uniform updates a page of the file stays needed until every record on
//! it has been written again, so the pages the reads need are about the
//! whole file until a compact. Once the file outgrows what the system can
//! hold of it, reads and updates wait for the disk ([`crate::engine`]'s
//! compact policy asks this for when a file is about to).
//!
//! The answer is an estimate of what the page cache could give the file --
//! its own pages already cached included, since the kernel would keep those
//! as readily as any other -- and nothing is held from one call to the
//! next: other processes take and give back memory all the while.

// The system's memory and the process's page faults, asked of the system.
#![allow(unsafe_code)]

/// The bytes of memory the page cache could hold of a file now: what the
/// machine has, less what the processes hold and the kernel keeps for
/// itself -- on Linux the smaller of the system's `MemAvailable` and what
/// the process's cgroup leaves (a container's `--memory`), on macOS and
/// iOS the physical memory less the apps', the wired and the compressed,
/// on Windows the available memory, a job's limit at most. `None` elsewhere.
pub fn room() -> Option<u64> {
    if let Some(assumed) = ASSUMED.with(|a| a.get()) {
        return assumed;
    }
    imp::room()
}

thread_local! {
    static ASSUMED: std::cell::Cell<Option<Option<u64>>> = const { std::cell::Cell::new(None) };
}

/// The major faults a second -- a page the process waited for the disk to
/// read -- past which [`faulting`] says it is waiting for the disk: at
/// 500 a second of 100 to 200 us each, a tenth of a thread's time. A file
/// that fits the cache takes none once its pages are in; one past it took
/// 2 000 to 3 000 a second in a container held to 2 GB (Linux reads 128 KB
/// around each) and 5 000 to 14 000 on this Mac, where macOS's own answer
/// to [`room`] misleads: under the pressure it compresses the apps' memory
/// and the room it reports grows, 2.4 to 2.9 GB while a 1.5 to 2.4 GB file
/// was read from the disk at 5 000 to 7 000 faults a second.
pub const FAULTING_AT: u64 = 500;

/// Whether the process has been waiting for the disk: its major faults a
/// second over the last second or more ([`FAULTING_AT`]), from
/// `getrusage`. Taken over the process, not a file -- the files a process
/// maps share the cache -- and measured over the time since the last
/// measure at least a second old, whoever asked: every caller sees the
/// same answer for the same second. `false` the first time it is asked,
/// and where the system does not count them.
pub fn faulting() -> bool {
    use std::time::Duration;
    let Some(faults) = major_faults() else {
        return false;
    };
    let now = std::time::Instant::now();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    match *last {
        Some((at, _, said)) if now - at < Duration::from_secs(1) => said,
        Some((at, before, _)) => {
            let rate = faults.saturating_sub(before) as f64 / (now - at).as_secs_f64();
            let said = rate >= FAULTING_AT as f64;
            *last = Some((now, faults, said));
            said
        }
        None => {
            *last = Some((now, faults, false));
            false
        }
    }
}

/// When [`faulting`] last measured, the faults then, and what it said.
static LAST: std::sync::Mutex<Option<(std::time::Instant, u64, bool)>> =
    std::sync::Mutex::new(None);

/// Starts the time [`faulting`] measures over afresh, and has it say
/// `false` until a second has passed: what a compact calls once its new
/// file is in place and read in. Its own faults -- the old file's records
/// read, the new file's pages read in after the swap -- say nothing of a
/// file outgrowing the cache, and counted they made the next compact due:
/// on this Mac a compact read its new file in at 30 000 to 56 000 faults
/// a second, the next look found the process faulting, and a 1.6 GB file
/// that took none was compacted every 6 s.
pub fn forget_faults() {
    if let Some(faults) = major_faults() {
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((std::time::Instant::now(), faults, false));
    }
}

/// The process's major faults so far (`getrusage`'s `ru_majflt`): its
/// `rusage` is two `timeval`s, two longs each, and fourteen longs, on Linux
/// and macOS alike.
#[cfg(unix)]
fn major_faults() -> Option<u64> {
    use std::ffi::c_long;
    #[repr(C)]
    struct Rusage {
        times: [c_long; 4],
        counts: [c_long; 14],
    }
    extern "C" {
        fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    }
    const RUSAGE_SELF: i32 = 0;
    let mut r = Rusage {
        times: [0; 4],
        counts: [0; 14],
    };
    // SAFETY: `r` is a whole `struct rusage` as both systems lay it out
    // (above: `timeval`s of two longs on 64 and 32 bits alike), writable
    // and as long as what the call writes into it; nothing else is passed
    // and the call keeps no pointer.
    (unsafe { getrusage(RUSAGE_SELF, &mut r) } == 0).then_some(r.counts[5] as u64)
}

#[cfg(not(unix))]
fn major_faults() -> Option<u64> {
    None
}

/// Has [`room`] answer `room` on this thread, `None` for the system's
/// answer again: how a test has a compact take the way a machine short of
/// memory has it take, whatever the machine running it holds.
#[doc(hidden)]
pub fn assume(room: Option<Option<u64>>) {
    ASSUMED.with(|a| a.set(room));
}

/// The process's resident memory as the system counts it: what it
/// allocated and touched, and the pages of the files it maps that it has
/// read -- which the system takes back first, so a mapped database's grows
/// with what was read of it. `/proc/self/statm` on Linux, `task_info` on
/// macOS and iOS, the working set on Windows; `None` elsewhere. Asked of the
/// system each call, for `/_metrics`.
pub fn resident() -> Option<u64> {
    imp::resident()
}

/// What a process's cgroup holds against its memory limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Charge {
    /// What the group is charged less its page cache -- `memory.current`
    /// less `memory.stat`'s `file`, as [`room`] counts it: the pages the
    /// kernel takes back first as the group nears its limit are not what
    /// brings the OOM killer.
    pub bytes: u64,
    /// The group's limit (`memory.max`), where one is set.
    pub limit: Option<u64>,
}

/// The charge of the process's cgroup v2 group whose limit leaves it the
/// least room -- the limit that binds first: a container's `--memory`, a
/// unit's `MemoryMax=`, wherever it is set from the process's group up to
/// the root -- or of its own group where none sets one. `None` outside a
/// cgroup v2 (a v1 host, a machine that is not Linux). Asked of the system
/// each call, for `/_metrics`.
pub fn charge() -> Option<Charge> {
    imp::charge()
}

/// cgroup v2's memory files, read under the root given: the system's
/// `/sys/fs/cgroup`, or a test's tree.
#[cfg(any(target_os = "linux", target_os = "android", test))]
mod cgroup {
    use super::Charge;
    use std::path::{Path, PathBuf};

    pub fn read_u64(path: &Path) -> Option<u64> {
        std::fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    pub fn stat(path: &Path, keys: &[&str]) -> Option<u64> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut sum = None;
        for l in text.lines() {
            let mut it = l.split_whitespace();
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                if keys.contains(&k) {
                    sum = Some(sum.unwrap_or(0) + v.parse::<u64>().ok()?);
                }
            }
        }
        sum
    }

    /// The process's group under `root`, from `own`, what
    /// `/proc/self/cgroup` says: `None` where it names no v2 group.
    fn own_dir(root: &Path, own: &str) -> Option<PathBuf> {
        let path = own.lines().find_map(|l| l.strip_prefix("0::"))?;
        Some(root.join(path.trim_start_matches('/')))
    }

    /// What the group at `dir` is charged less its page cache.
    fn charged(dir: &Path) -> Option<u64> {
        let current = read_u64(&dir.join("memory.current"))?;
        let file = stat(&dir.join("memory.stat"), &["file"]).unwrap_or(0);
        Some(current.saturating_sub(file))
    }

    /// The group from the process's up to `root` whose limit leaves the
    /// least room: its charge and its limit. A group with no limit says
    /// "max", which does not parse, and is passed by unread.
    pub fn bound(root: &Path, own: &str) -> Option<(u64, u64)> {
        let mut dir = own_dir(root, own)?;
        let mut least: Option<(u64, u64)> = None;
        loop {
            if let Some(max) = read_u64(&dir.join("memory.max")) {
                if let Some(bytes) = charged(&dir) {
                    let room = |(b, m): (u64, u64)| m.saturating_sub(b);
                    if least.is_none_or(|l| room((bytes, max)) < room(l)) {
                        least = Some((bytes, max));
                    }
                }
            }
            if dir == root || !dir.pop() {
                break;
            }
        }
        least
    }

    /// [`super::charge`], under `root`.
    pub fn charge(root: &Path, own: &str) -> Option<Charge> {
        if let Some((bytes, limit)) = bound(root, own) {
            return Some(Charge {
                bytes,
                limit: Some(limit),
            });
        }
        let bytes = charged(&own_dir(root, own)?)?;
        Some(Charge { bytes, limit: None })
    }
}

#[cfg(target_vendor = "apple")]
mod imp {
    /// `vm_statistics64`, `HOST_VM_INFO64`'s answer: counts of pages.
    #[repr(C, align(8))]
    #[derive(Default)]
    struct VmStatistics64 {
        free_count: u32,
        active_count: u32,
        inactive_count: u32,
        wire_count: u32,
        zero_fill_count: u64,
        reactivations: u64,
        pageins: u64,
        pageouts: u64,
        faults: u64,
        cow_faults: u64,
        lookups: u64,
        hits: u64,
        purges: u64,
        purgeable_count: u32,
        speculative_count: u32,
        decompressions: u64,
        compressions: u64,
        swapins: u64,
        swapouts: u64,
        compressor_page_count: u32,
        throttled_count: u32,
        external_page_count: u32,
        internal_page_count: u32,
        total_uncompressed_pages_in_compressor: u64,
    }

    const HOST_VM_INFO64: i32 = 4;

    /// `mach_task_basic_info`, `MACH_TASK_BASIC_INFO`'s answer: three
    /// sizes, two `time_value_t`s (seconds and microseconds), a policy and
    /// a suspend count. The header packs it to 4, which moves none of these
    /// fields: 48 bytes either way.
    #[repr(C)]
    #[derive(Default)]
    struct TaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time: [i32; 2],
        system_time: [i32; 2],
        policy: i32,
        suspend_count: i32,
    }

    const MACH_TASK_BASIC_INFO: u32 = 20;

    extern "C" {
        /// The task's own port, which `mach_task_self()` reads: set before
        /// `main` and never again.
        static mach_task_self_: u32;
        fn task_info(task: u32, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
        fn mach_host_self() -> u32;
        fn host_statistics64(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
        fn host_page_size(host: u32, size: *mut usize) -> i32;
        fn sysctlbyname(
            name: *const u8,
            old: *mut u8,
            old_len: *mut usize,
            new: *const u8,
            new_len: usize,
        ) -> i32;
    }

    /// The host port, taken once: each `mach_host_self` adds a reference
    /// to the process's right that nothing gives back.
    fn host() -> u32 {
        static HOST: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        // SAFETY: the call takes nothing and reads no memory of ours.
        *HOST.get_or_init(|| unsafe { mach_host_self() })
    }

    pub fn room() -> Option<u64> {
        let mut memsize = 0u64;
        let mut len = std::mem::size_of::<u64>();
        // SAFETY: the name is a C string literal, NUL-ended; `old` is
        // `memsize`, the `u64` `hw.memsize` is, and `old_len` says its 8
        // bytes, so the call writes no further; no new value is set.
        let r = unsafe {
            sysctlbyname(
                c"hw.memsize".as_ptr().cast(),
                (&mut memsize as *mut u64).cast(),
                &mut len,
                std::ptr::null(),
                0,
            )
        };
        if r != 0 || memsize == 0 {
            return None;
        }
        let mut page = 0usize;
        // SAFETY: `page` is the `vm_size_t` (a `usize`) the call writes.
        if unsafe { host_page_size(host(), &mut page) } != 0 || page == 0 {
            return None;
        }
        let mut s = VmStatistics64::default();
        let mut count = (std::mem::size_of::<VmStatistics64>() / 4) as u32;
        // SAFETY: `s` is writable and 8-aligned, as `vm_statistics64` is
        // declared; `count` says its length in the 4-byte units the call
        // counts in (`HOST_VM_INFO64_COUNT`, 38, for these 152 bytes), and
        // the call writes no more than `count` of them.
        let r = unsafe {
            host_statistics64(
                host(),
                HOST_VM_INFO64,
                (&mut s as *mut VmStatistics64).cast(),
                &mut count,
            )
        };
        if r != 0 {
            return None;
        }
        // What Activity Monitor calls the apps' memory, the wired memory
        // and the compressed: what the file's pages cannot take from.
        let apps = s.internal_page_count.saturating_sub(s.purgeable_count) as u64;
        let held = (apps + s.wire_count as u64 + s.compressor_page_count as u64) * page as u64;
        Some(memsize.saturating_sub(held))
    }

    pub fn resident() -> Option<u64> {
        let mut info = TaskBasicInfo::default();
        let mut count = (std::mem::size_of::<TaskBasicInfo>() / 4) as u32;
        // SAFETY: `info` is writable and 8-aligned, past the 4 the header
        // asks; `count` says its length in the 4-byte units the call counts
        // in (`MACH_TASK_BASIC_INFO_COUNT`, 12), and the call writes no more
        // than `count` of them. `mach_task_self_` is read, never written.
        let r = unsafe {
            task_info(
                mach_task_self_,
                MACH_TASK_BASIC_INFO,
                (&mut info as *mut TaskBasicInfo).cast(),
                &mut count,
            )
        };
        (r == 0).then_some(info.resident_size)
    }

    pub fn charge() -> Option<super::Charge> {
        None
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use super::cgroup::{self, read_u64, stat};
    use std::path::Path;

    /// Where the system mounts cgroup v2's tree.
    const CGROUP: &str = "/sys/fs/cgroup";

    pub fn room() -> Option<u64> {
        let system = mem_available();
        let group = cgroup_room();
        match (system, group) {
            (Some(s), Some(g)) => Some(s.min(g)),
            (s, g) => s.or(g),
        }
    }

    /// `MemAvailable` from `/proc/meminfo`: the free memory and what the
    /// kernel can take back of its caches, ours among them. Inside a
    /// container this is the machine's.
    fn mem_available() -> Option<u64> {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }

    /// What the process's cgroup leaves the page cache: its limit less
    /// what it holds that is not file pages, the least of it from the
    /// process's group up to the root -- the page cache is charged to the
    /// group, so a container's `--memory` bounds it. cgroup v2, then v1's
    /// memory controller; `None` with no limit anywhere.
    fn cgroup_room() -> Option<u64> {
        let own = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        if own.lines().any(|l| l.starts_with("0::")) {
            let (bytes, limit) = cgroup::bound(Path::new(CGROUP), &own)?;
            return Some(limit.saturating_sub(bytes));
        }
        let path = own.lines().find_map(|l| {
            let mut parts = l.splitn(3, ':');
            let (_, controllers, path) = (parts.next()?, parts.next()?, parts.next()?);
            controllers
                .split(',')
                .any(|c| c == "memory")
                .then_some(path)
        })?;
        let mut dir = Path::new("/sys/fs/cgroup/memory").join(path.trim_start_matches('/'));
        // Inside a container the group is the mount's root, whatever the
        // path the host gave it.
        if !dir.join("memory.limit_in_bytes").exists() {
            dir = Path::new("/sys/fs/cgroup/memory").to_path_buf();
        }
        v1_room(&dir)
    }

    pub fn charge() -> Option<super::Charge> {
        let own = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        cgroup::charge(Path::new(CGROUP), &own)
    }

    /// `/proc/self/statm`'s second field, the pages resident: a line of
    /// seven numbers the kernel writes without walking the mappings, as
    /// `/proc/self/status` and `smaps` do.
    pub fn resident() -> Option<u64> {
        extern "C" {
            fn getpagesize() -> i32;
        }
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        // SAFETY: the call takes nothing and reads no memory of ours.
        let page = unsafe { getpagesize() };
        Some(pages * u64::try_from(page).ok()?)
    }

    fn v1_room(dir: &Path) -> Option<u64> {
        let limit = read_u64(&dir.join("memory.limit_in_bytes"))?;
        // No limit is the largest page-aligned i64.
        if limit >= 1 << 62 {
            return None;
        }
        let usage = read_u64(&dir.join("memory.usage_in_bytes"))?;
        let file = stat(
            &dir.join("memory.stat"),
            &["total_inactive_file", "total_active_file"],
        )
        .unwrap_or(0);
        Some(limit.saturating_sub(usage.saturating_sub(file)))
    }
}

#[cfg(not(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android",
    windows
)))]
mod imp {
    pub fn room() -> Option<u64> {
        None
    }

    pub fn resident() -> Option<u64> {
        None
    }

    pub fn charge() -> Option<super::Charge> {
        None
    }
}

/// Windows' (docs/design/windows.md, 7j): `GlobalMemoryStatusEx`'s available
/// physical memory -- the standby list among it, the cached pages the
/// system takes back as readily as free ones, as Linux's `MemAvailable`
/// counts its cache -- and no more than a job's memory limit where the
/// process is in a job that sets one, a container's. A job's limit is on
/// what its processes commit, which a file's cached pages are not, so it
/// bounds the room rather than being subtracted from: a container's
/// process compacts as one held to its memory would. Windows counts a
/// process's faults soft and hard together (`GetProcessMemoryInfo`), with
/// no count of the ones that waited for the disk, so [`super::faulting`]
/// says `false` there and the room alone decides.
#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    /// `MEMORYSTATUSEX`.
    #[repr(C)]
    struct MemoryStatus {
        length: u32,
        load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }

    /// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`, its basic limits first.
    #[repr(C)]
    #[derive(Default)]
    struct JobLimits {
        per_process_time: i64,
        per_job_time: i64,
        flags: u32,
        min_working_set: usize,
        max_working_set: usize,
        active_processes: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
        io: [u64; 6],
        process_memory: usize,
        job_memory: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x100;
    const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x200;

    /// `PROCESS_MEMORY_COUNTERS`: a length, the page faults, then sizes.
    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemory {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged_pool: usize,
        quota_paged_pool: usize,
        quota_peak_non_paged_pool: usize,
        quota_non_paged_pool: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        /// psapi's `GetProcessMemoryInfo`, which kernel32 has exported
        /// under this name since Windows 7: no other library to link.
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemory,
            cb: u32,
        ) -> i32;
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
        fn QueryInformationJobObject(
            job: *mut c_void,
            class: i32,
            info: *mut c_void,
            len: u32,
            returned: *mut u32,
        ) -> i32;
    }

    pub fn room() -> Option<u64> {
        let mut s = MemoryStatus {
            length: std::mem::size_of::<MemoryStatus>() as u32,
            load: 0,
            total_phys: 0,
            avail_phys: 0,
            total_page_file: 0,
            avail_page_file: 0,
            total_virtual: 0,
            avail_virtual: 0,
            avail_extended_virtual: 0,
        };
        // SAFETY: the call fills the struct, whose length it is told.
        if unsafe { GlobalMemoryStatusEx(&mut s) } == 0 || s.avail_phys == 0 {
            return None;
        }
        Some(job_limit().map_or(s.avail_phys, |l| l.min(s.avail_phys)))
    }

    /// The working set: Windows' resident memory, the pages of the files
    /// it maps among them as on Linux and macOS.
    pub fn resident() -> Option<u64> {
        let mut m = ProcessMemory {
            cb: std::mem::size_of::<ProcessMemory>() as u32,
            ..ProcessMemory::default()
        };
        // SAFETY: the struct is the call's, its length passed and held in
        // `cb` as the call asks; the process's pseudo-handle needs no
        // closing.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) };
        (ok != 0).then_some(m.working_set as u64)
    }

    /// A job's limit is on what its processes commit, not on a charge the
    /// system reports as a cgroup's: none here.
    pub fn charge() -> Option<super::Charge> {
        None
    }

    /// The least memory limit the job the process is in sets, if it is in
    /// one that sets any: the query of no job answers for the process's
    /// own, and fails where it is in none.
    fn job_limit() -> Option<u64> {
        let mut info = JobLimits::default();
        // SAFETY: the struct is the class's, its length passed; no handle
        // asks for the process's own job.
        let ok = unsafe {
            QueryInformationJobObject(
                std::ptr::null_mut(),
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                (&mut info as *mut JobLimits).cast(),
                std::mem::size_of::<JobLimits>() as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return None;
        }
        let process = (info.flags & JOB_OBJECT_LIMIT_PROCESS_MEMORY != 0)
            .then_some(info.process_memory as u64);
        let job = (info.flags & JOB_OBJECT_LIMIT_JOB_MEMORY != 0).then_some(info.job_memory as u64);
        match (process, job) {
            (Some(p), Some(j)) => Some(p.min(j)),
            (p, j) => p.or(j),
        }
    }
}

#[cfg(test)]
mod tests {
    /// Where the system says, it says something between nothing and the
    /// machine.
    #[test]
    fn the_room_is_some_of_the_machine() {
        #[cfg(any(target_vendor = "apple", target_os = "linux", windows))]
        {
            let r = super::room().expect("the system says");
            assert!(r > 0 && r < 1 << 50, "{r}");
        }
    }

    /// The process's resident memory as another reader of the same counter
    /// tells it, read between two of ours and within half and twice them:
    /// the binary's other tests allocate as this one runs. And its cgroup's
    /// charge, where its group is charged, holds at least half the
    /// process's own anonymous pages. These reach `resident`'s and
    /// `charge`'s calls of the system in the sanitized tests (`make
    /// sanitize`, docs/design/conventions.md#sanitizers), which run no
    /// test of fennec-http's, whose `tests/resident.rs` holds the gauge.
    #[test]
    fn the_resident_memory_is_what_the_system_tells_of_the_process() {
        /// `/proc/self/status`'s line `key`, in bytes.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        fn status(key: &str) -> u64 {
            let text = std::fs::read_to_string("/proc/self/status").unwrap();
            let line = text.lines().find_map(|l| l.strip_prefix(key)).unwrap();
            let kb: u64 = line.split_whitespace().next().unwrap().parse().unwrap();
            kb * 1024
        }

        /// What the system's other reader says, in bytes.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        fn told() -> Option<u64> {
            Some(status("VmRSS:"))
        }
        #[cfg(target_os = "macos")]
        fn told() -> Option<u64> {
            let pid = std::process::id().to_string();
            let out = std::process::Command::new("ps")
                .args(["-o", "rss=", "-p", &pid])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let kb: u64 = String::from_utf8(out.stdout)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            Some(kb * 1024)
        }
        #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
        fn told() -> Option<u64> {
            None
        }

        #[cfg(any(target_vendor = "apple", target_os = "linux", windows))]
        {
            let before = super::resident().expect("the system says");
            let other = told();
            let after = super::resident().expect("the system says");
            for r in [before, after] {
                // A test binary's code and threads, and less than a machine.
                assert!(r > 1 << 20 && r < 1 << 50, "{r}");
            }
            if let Some(other) = other {
                let (lo, hi) = (before.min(after) / 2, before.max(after) * 2);
                assert!(
                    (lo..=hi).contains(&other),
                    "ours {before} and {after}, the system's {other}"
                );
            }
        }

        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let own = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
            let charged = own
                .lines()
                .find_map(|l| l.strip_prefix("0::"))
                .is_some_and(|g| {
                    let dir =
                        std::path::Path::new("/sys/fs/cgroup").join(g.trim_start_matches('/'));
                    dir.join("memory.current").exists()
                });
            match super::charge() {
                Some(c) => {
                    let anon = status("RssAnon:");
                    assert!(c.bytes >= anon / 2, "{c:?}, the process's own {anon}");
                }
                None => assert!(!charged, "{own}: a charged group read as none"),
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        assert_eq!(super::charge(), None);
    }

    /// A cgroup v2 tree under `root`: each group's path, its `memory.max`,
    /// `memory.current` and `memory.stat`'s `file`, in MiB.
    fn tree(root: &std::path::Path, groups: &[(&str, Option<u64>, u64, u64)]) {
        const MIB: u64 = 1 << 20;
        let _ = std::fs::remove_dir_all(root);
        for (path, max, current, file) in groups {
            let dir = root.join(path);
            std::fs::create_dir_all(&dir).unwrap();
            let max = max.map_or("max".to_string(), |m| (m * MIB).to_string());
            std::fs::write(dir.join("memory.max"), format!("{max}\n")).unwrap();
            std::fs::write(dir.join("memory.current"), format!("{}\n", current * MIB)).unwrap();
            let stat = format!("anon 12345\nfile {}\nkernel 678\n", file * MIB);
            std::fs::write(dir.join("memory.stat"), stat).unwrap();
        }
    }

    /// The charge is of the group whose limit leaves the least room, which
    /// is neither the process's own group nor the one with the least
    /// limit, less its page cache; with no limit up the tree, the process's
    /// own group's, with none; and nothing where the process names no v2
    /// group. [`super::room`] reads the same group's room.
    #[test]
    fn the_charge_is_the_binding_group_s_less_its_page_cache() {
        use super::{cgroup, Charge};
        const MIB: u64 = 1 << 20;
        let root = std::env::temp_dir().join(format!("fennecdb-cgroup-{}", std::process::id()));
        // A node's 4 GiB nearly taken by others (200 MiB of room), the
        // pod's 1 GiB half taken (512), the container under no limit.
        tree(
            &root,
            &[
                ("kubepods", Some(4096), 4000, 104),
                ("kubepods/pod", Some(1024), 600, 88),
                ("kubepods/pod/ctr", None, 500, 50),
            ],
        );
        let own = "0::/kubepods/pod/ctr\n";
        let binding = Charge {
            bytes: 3896 * MIB,
            limit: Some(4096 * MIB),
        };
        assert_eq!(cgroup::charge(&root, own), Some(binding));
        assert_eq!(cgroup::bound(&root, own), Some((3896 * MIB, 4096 * MIB)));

        tree(&root, &[("a", None, 10, 4), ("a/b", None, 7, 3)]);
        let unbound = Charge {
            bytes: 4 * MIB,
            limit: None,
        };
        assert_eq!(cgroup::charge(&root, "0::/a/b\n"), Some(unbound));
        assert_eq!(cgroup::bound(&root, "0::/a/b\n"), None);
        // A v1 host names its controllers, and no `0::` group.
        assert_eq!(cgroup::charge(&root, "4:memory:/a/b\n"), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
