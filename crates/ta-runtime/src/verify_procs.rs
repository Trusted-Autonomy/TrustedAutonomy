//! Descendant tracking for verification commands.
//!
//! The timeout kills the command's process group, but a command that calls
//! `setsid` or `setpgid` (a daemon, a test server, `set -m` job control) leaves
//! that group and would keep running, and keep writing to staging or the scratch
//! directory, after verification has returned. [`Tracker`] closes that gap on
//! Unix. While the command runs it samples the process table and remembers every
//! descendant (pid plus start time, so a recycled pid is never mistaken for the
//! original). At the end of the run it kills every tracked process and the group,
//! sweeps again for stragglers, and reports what was still running and what could
//! not be stopped.
//!
//! Three sources feed the tracked set:
//!
//! - ancestry: a process whose parent is the command or an already tracked
//!   descendant;
//! - a per-run environment marker ([`MARKER_VAR`]) that the command and everything
//!   it starts inherit. It finds a process that was re-parented to init before the
//!   next sample (a double fork, `setsid sh -c 'daemon &'`) and so lost its
//!   ancestry. Linux exposes the environment of every same-user process; macOS
//!   hides the environment of Apple platform binaries (`/bin/sleep`,
//!   `/usr/bin/perl`), so the marker cannot be read from those;
//! - the command's working directory: a same-user process re-parented to init that
//!   started after the command and runs in the command's directory (the staging
//!   copy) or below it. This is the macOS answer for platform binaries, and also
//!   catches an orphan that scrubbed its environment.
//!
//! Only same-user processes that started after the command did are examined, and a
//! process is remembered as unrelated only after it has been seen unmarked for a
//! second (during an `exec` its environment cannot be read reliably).
//!
//! Limits, stated plainly: an orphan that scrubs its environment, leaves the working
//! directory, and is created between two samples is not found by this tracker. On
//! Linux with bubblewrap the PID namespace (`--unshare-pid`, `--die-with-parent`)
//! ends that case too; on macOS and under Landlock alone it is a residual risk. On
//! Windows the Job Object kills the whole tree and none of this runs.

use std::fmt;

/// Environment variable carrying the per-run marker.
#[cfg(unix)]
pub(crate) const MARKER_VAR: &str = "TA_VERIFY_RUN";

/// A process named in a report.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ProcDesc {
    pub pid: u32,
    pub name: String,
}

impl fmt::Display for ProcDesc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.name.is_empty() {
            write!(f, "pid {}", self.pid)
        } else {
            write!(f, "{} (pid {})", self.name, self.pid)
        }
    }
}

/// What the end-of-run sweep found.
#[derive(Debug, Clone, Default)]
pub(crate) struct Sweep {
    /// Descendants of the command still running when it ended (the command
    /// itself excluded). All of them were killed; see `survivors` for those that
    /// would not die.
    pub left_running: Vec<ProcDesc>,
    /// Tracked processes still alive after the kill rounds.
    pub survivors: Vec<ProcDesc>,
    /// The tracked set hit its size bound, so the sweep may be incomplete.
    pub overflow: bool,
}

impl Sweep {
    pub(crate) fn is_clean(&self) -> bool {
        self.left_running.is_empty() && self.survivors.is_empty() && !self.overflow
    }
}

#[cfg(unix)]
pub(crate) use unix::Tracker;

#[cfg(unix)]
mod unix {
    use super::{ProcDesc, Sweep, MARKER_VAR};
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// Most descendants remembered; beyond it the run is reported as incomplete.
    const MAX_TRACKED: usize = 4096;
    /// Most processes remembered as "examined, no marker".
    const MAX_CLEAN_CACHE: usize = 200_000;
    /// Shortest gap between two samples while the command runs.
    const MIN_INTERVAL: Duration = Duration::from_millis(100);
    /// A sample may cost at most 1/20 of the time until the next one.
    const COST_FACTOR: u32 = 20;
    /// How long a killed process is given to disappear.
    const DEATH_WAIT: Duration = Duration::from_secs(3);
    /// A process without the marker is only remembered as clean once it has been
    /// seen without it this long: while it is young it may be in the middle of an
    /// `exec`, when its arguments and environment cannot be read reliably.
    const YOUNG_RECHECK: Duration = Duration::from_secs(1);

    #[derive(Debug, Clone)]
    pub(super) struct ProcInfo {
        pub pid: u32,
        pub ppid: u32,
        /// Opaque start stamp (clock ticks since boot on Linux, microseconds
        /// since the epoch on macOS); equal only for the same process.
        pub start: u64,
        pub uid: u32,
        pub zombie: bool,
        pub name: String,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    struct ProcId {
        pid: u32,
        start: u64,
    }

    impl ProcInfo {
        fn id(&self) -> ProcId {
            ProcId {
                pid: self.pid,
                start: self.start,
            }
        }
    }

    // ── process table ───────────────────────────────────────────────────────

    #[cfg(target_os = "linux")]
    pub(super) fn snapshot() -> Option<Vec<ProcInfo>> {
        use std::os::unix::fs::MetadataExt;
        let dir = std::fs::read_dir("/proc").ok()?;
        let mut out = Vec::new();
        for entry in dir.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue; // exited since the listing
            };
            // `pid (comm) S ppid ...`: comm may hold spaces and parentheses, so
            // everything after the LAST `)` is split into fields.
            let Some((head, rest)) = stat.rsplit_once(')') else {
                continue;
            };
            let name = head
                .split_once('(')
                .map(|(_, c)| c)
                .unwrap_or("")
                .to_string();
            let fields: Vec<&str> = rest.split_whitespace().collect();
            // fields[0] = state (3rd stat field), [1] = ppid, [19] = starttime (22nd).
            let (Some(state), Some(ppid), Some(start)) = (
                fields.first(),
                fields.get(1).and_then(|v| v.parse::<u32>().ok()),
                fields.get(19).and_then(|v| v.parse::<u64>().ok()),
            ) else {
                continue;
            };
            let uid = std::fs::metadata(format!("/proc/{pid}"))
                .map(|m| m.uid())
                .unwrap_or(u32::MAX);
            out.push(ProcInfo {
                pid,
                ppid,
                start,
                uid,
                zombie: matches!(*state, "Z" | "X"),
                name,
            });
        }
        Some(out)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn snapshot() -> Option<Vec<ProcInfo>> {
        use std::ffi::c_void;
        use std::mem::size_of;
        // SAFETY: libproc calls with correctly sized, owned buffers; every field read
        // is from a struct the call filled in (zero-initialised first).
        unsafe {
            let count = libc::proc_listallpids(std::ptr::null_mut(), 0);
            if count <= 0 {
                return None;
            }
            let cap = count as usize + 128;
            let mut pids = vec![0 as libc::pid_t; cap];
            let got = libc::proc_listallpids(
                pids.as_mut_ptr() as *mut c_void,
                (cap * size_of::<libc::pid_t>()) as libc::c_int,
            );
            if got <= 0 {
                return None;
            }
            // The call reports a count of pids (documented as bytes on some SDKs).
            let n = (got as usize).min(cap);
            let mut out = Vec::with_capacity(n);
            for &pid in &pids[..n] {
                if pid <= 0 {
                    continue;
                }
                let mut info: libc::proc_bsdinfo = std::mem::zeroed();
                let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
                let r = libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTBSDINFO,
                    0,
                    &mut info as *mut _ as *mut c_void,
                    size,
                );
                if r != size || info.pbi_pid != pid as u32 {
                    continue; // exited, or not readable
                }
                let comm: Vec<u8> = info
                    .pbi_comm
                    .iter()
                    .take_while(|c| **c != 0)
                    .map(|c| *c as u8)
                    .collect();
                out.push(ProcInfo {
                    pid: pid as u32,
                    ppid: info.pbi_ppid,
                    start: info
                        .pbi_start_tvsec
                        .saturating_mul(1_000_000)
                        .saturating_add(info.pbi_start_tvusec),
                    uid: info.pbi_uid,
                    zombie: info.pbi_status == libc::SZOMB,
                    name: String::from_utf8_lossy(&comm).into_owned(),
                });
            }
            Some(out)
        }
    }

    /// No process table on this Unix: only the process-group kill applies.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub(super) fn snapshot() -> Option<Vec<ProcInfo>> {
        None
    }

    /// Whether the environment of `pid` holds exactly `marker` (`NAME=value`).
    /// `false` when it cannot be read (other user, hardened process, exited).
    #[cfg(target_os = "linux")]
    fn env_has_marker(pid: u32, marker: &str, _buf: &mut Vec<u8>) -> bool {
        match std::fs::read(format!("/proc/{pid}/environ")) {
            Ok(bytes) => bytes.split(|b| *b == 0).any(|e| e == marker.as_bytes()),
            Err(_) => false,
        }
    }

    #[cfg(target_os = "macos")]
    fn env_has_marker(pid: u32, marker: &str, buf: &mut Vec<u8>) -> bool {
        use std::ffi::c_void;
        if buf.is_empty() {
            let mut argmax: libc::c_int = 0;
            let mut len = std::mem::size_of::<libc::c_int>();
            let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
            // SAFETY: `argmax`/`len` are valid for the call.
            let r = unsafe {
                libc::sysctl(
                    mib.as_mut_ptr(),
                    2,
                    &mut argmax as *mut _ as *mut c_void,
                    &mut len,
                    std::ptr::null_mut(),
                    0,
                )
            };
            let size = if r == 0 && argmax > 0 {
                argmax as usize
            } else {
                1 << 20
            };
            buf.resize(size, 0);
        }
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
        let mut size = buf.len();
        // SAFETY: `buf` is valid for `size` bytes for the call.
        let r = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buf.as_mut_ptr() as *mut c_void,
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if r != 0 || size < 4 {
            return false;
        }
        // Layout: argc (i32), exec path, NUL padding, argv strings, env strings.
        buf[4..size]
            .split(|b| *b == 0)
            .any(|e| e == marker.as_bytes())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn env_has_marker(_pid: u32, _marker: &str, _buf: &mut Vec<u8>) -> bool {
        false
    }

    /// Current directory of `pid`, resolved. `None` when it cannot be read.
    #[cfg(target_os = "linux")]
    fn cwd_of(pid: u32) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    #[cfg(target_os = "macos")]
    fn cwd_of(pid: u32) -> Option<PathBuf> {
        use std::ffi::{c_void, CStr};
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: the buffer is zero-initialised, correctly sized for the flavor, and
        // only read after the call reports it filled in the whole struct.
        unsafe {
            let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
            let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
            let r = libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                &mut info as *mut _ as *mut c_void,
                size,
            );
            if r != size {
                return None;
            }
            let path = CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr() as *const libc::c_char);
            if path.to_bytes().is_empty() {
                return None;
            }
            Some(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn cwd_of(_pid: u32) -> Option<PathBuf> {
        None
    }

    fn kill_pid(pid: u32) {
        if pid <= 1 {
            return;
        }
        // SAFETY: plain syscall on a pid whose start time was just verified.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }

    // ── tracker ─────────────────────────────────────────────────────────────

    /// Remembers the descendants of one verification command.
    pub(crate) struct Tracker {
        root: u32,
        root_start: Option<u64>,
        marker: String,
        /// Canonical working directory of the command.
        workdir: Option<PathBuf>,
        uid: u32,
        own_pid: u32,
        tracked: HashMap<ProcId, String>,
        clean: HashSet<ProcId>,
        /// First time each not-yet-clean process was seen without the marker.
        unmarked_since: HashMap<ProcId, Instant>,
        overflow: bool,
        env_buf: Vec<u8>,
        next_due: Instant,
        supported: bool,
    }

    impl Tracker {
        /// `root` is the pid of the command just started; `marker_value` the value
        /// of [`MARKER_VAR`] in its environment; `workdir` the directory it runs in.
        pub(crate) fn new(root: u32, marker_value: &str, workdir: &Path) -> Self {
            let snap = snapshot();
            let supported = snap.is_some();
            let root_start = snap
                .as_ref()
                .and_then(|s| s.iter().find(|p| p.pid == root).map(|p| p.start));
            if !supported {
                tracing::warn!(
                    "this host exposes no process table the verification tracker can read; \
                     only the command's process group is killed when it ends"
                );
            }
            // SAFETY: plain syscalls with no arguments.
            let (uid, own_pid) = unsafe { (libc::geteuid(), libc::getpid() as u32) };
            Self {
                root,
                root_start,
                workdir: std::fs::canonicalize(workdir).ok(),
                marker: format!("{MARKER_VAR}={marker_value}"),
                uid,
                own_pid,
                tracked: HashMap::new(),
                clean: HashSet::new(),
                unmarked_since: HashMap::new(),
                overflow: false,
                env_buf: Vec::new(),
                next_due: Instant::now(),
                supported,
            }
        }

        /// Whether `pid` runs in the command's working directory (or below it).
        fn in_workdir(&self, pid: u32) -> bool {
            match (&self.workdir, cwd_of(pid)) {
                (Some(dir), Some(cwd)) => cwd.starts_with(dir),
                _ => false,
            }
        }

        /// Sample the process table when the interval has elapsed. Cheap to call
        /// every loop turn. The gap grows with the measured cost of a sample, so
        /// tracking never takes more than about 5% of a core.
        pub(crate) fn tick(&mut self, now: Instant) {
            if !self.supported || now < self.next_due {
                return;
            }
            let started = Instant::now();
            self.sample();
            let cost = started.elapsed();
            self.next_due = Instant::now() + MIN_INTERVAL.max(cost * COST_FACTOR);
        }

        fn add(&mut self, p: &ProcInfo) -> bool {
            if self.tracked.len() >= MAX_TRACKED {
                if !self.overflow {
                    tracing::warn!(
                        limit = MAX_TRACKED,
                        "the verification command started more processes than TA tracks; \
                         cleanup after it may be incomplete"
                    );
                }
                self.overflow = true;
                return false;
            }
            self.tracked.insert(p.id(), p.name.clone());
            true
        }

        /// Refresh the tracked set from a new process table. Returns the table.
        fn sample(&mut self) -> Option<Vec<ProcInfo>> {
            let snap = snapshot()?;
            let by_pid: HashMap<u32, usize> =
                snap.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
            let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
            for (i, p) in snap.iter().enumerate() {
                children.entry(p.ppid).or_default().push(i);
            }
            // Forget the dead (and recycled pids): only the living matter.
            self.tracked.retain(|id, _| {
                by_pid
                    .get(&id.pid)
                    .is_some_and(|&i| snap[i].start == id.start && !snap[i].zombie)
            });
            self.unmarked_since.retain(|id, _| {
                by_pid
                    .get(&id.pid)
                    .is_some_and(|&i| snap[i].start == id.start)
            });

            loop {
                let mut added = false;
                // Ancestry: children of the command and of tracked descendants.
                let mut frontier: Vec<u32> = self.tracked.keys().map(|id| id.pid).collect();
                if by_pid.get(&self.root).is_some_and(|&i| {
                    self.root_start.is_none_or(|s| snap[i].start == s) && !snap[i].zombie
                }) {
                    frontier.push(self.root);
                }
                while let Some(parent) = frontier.pop() {
                    for &i in children.get(&parent).into_iter().flatten() {
                        let p = &snap[i];
                        if p.pid == self.own_pid
                            || p.pid == self.root
                            || p.zombie
                            || self.tracked.contains_key(&p.id())
                        {
                            continue;
                        }
                        if self.add(p) {
                            added = true;
                            frontier.push(p.pid);
                        }
                    }
                }
                // Orphans that lost their ancestry: claimed by the run marker in their
                // environment, or (the environment of Apple platform binaries is hidden
                // from other processes) by being re-parented to init with the command's
                // working directory. Each candidate is examined until it is seen clean.
                for p in &snap {
                    if p.uid != self.uid
                        || p.zombie
                        || p.pid == self.own_pid
                        || p.pid == self.root
                        || self.root_start.is_some_and(|s| p.start < s)
                        || self.tracked.contains_key(&p.id())
                        || self.clean.contains(&p.id())
                    {
                        continue;
                    }
                    let claimed = env_has_marker(p.pid, &self.marker, &mut self.env_buf)
                        || (p.ppid == 1 && self.in_workdir(p.pid));
                    if claimed {
                        if self.add(p) {
                            added = true;
                        }
                    } else {
                        let now = Instant::now();
                        let first = *self.unmarked_since.entry(p.id()).or_insert(now);
                        if now.duration_since(first) >= YOUNG_RECHECK {
                            self.unmarked_since.remove(&p.id());
                            if self.clean.len() >= MAX_CLEAN_CACHE {
                                self.clean.clear();
                            }
                            self.clean.insert(p.id());
                        }
                    }
                }
                if !added {
                    break;
                }
            }
            Some(snap)
        }

        /// Tracked processes alive in `snap`.
        fn alive(&self, snap: &[ProcInfo]) -> Vec<ProcDesc> {
            let mut out: Vec<ProcDesc> = snap
                .iter()
                .filter(|p| !p.zombie && self.tracked.contains_key(&p.id()))
                .map(|p| ProcDesc {
                    pid: p.pid,
                    name: p.name.clone(),
                })
                .collect();
            out.sort_by_key(|d| d.pid);
            out
        }

        /// End of the run: record what is still running, kill it all (`kill_group`
        /// ends the command's process group; it is called every round, it is
        /// idempotent), sweep for stragglers and report. Call once, after the
        /// command exited or was told to stop.
        pub(crate) fn finish(&mut self, kill_group: &mut dyn FnMut()) -> Sweep {
            let mut sweep = Sweep::default();
            if !self.supported {
                kill_group();
                return sweep;
            }
            if let Some(snap) = self.sample() {
                sweep.left_running = self.alive(&snap);
            }
            let deadline = Instant::now() + DEATH_WAIT;
            loop {
                kill_group();
                let Some(snap) = self.sample() else {
                    break;
                };
                let alive = self.alive(&snap);
                if alive.is_empty() {
                    break;
                }
                for p in &alive {
                    kill_pid(p.pid);
                }
                if Instant::now() >= deadline {
                    sweep.survivors = alive;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
                // Anything that survived the signal is looked at again next round,
                // together with whatever it started in the meantime.
            }
            sweep.overflow = self.overflow;
            sweep
        }
    }

    #[cfg(test)]
    impl Tracker {
        pub(super) fn tracked_pids(&self) -> Vec<u32> {
            self.tracked.keys().map(|id| id.pid).collect()
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::unix::snapshot;
    use super::*;
    use std::path::Path;

    #[test]
    fn snapshot_sees_this_process_with_its_parent_and_start() {
        let snap = snapshot().expect("this host has a process table");
        let me = std::process::id();
        let mine = snap
            .iter()
            .find(|p| p.pid == me)
            .expect("the running test process is listed");
        // SAFETY: plain syscall.
        assert_eq!(mine.ppid, unsafe { libc::getppid() } as u32);
        assert!(!mine.zombie);
        assert!(mine.start > 0);
    }

    #[test]
    fn tracker_follows_a_child_and_kills_it_at_finish() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 30 & wait"])
            .env(MARKER_VAR, "unit-run-1")
            .spawn()
            .unwrap();
        let workdir = tempfile::tempdir().unwrap();
        let mut t = Tracker::new(child.id(), "unit-run-1", workdir.path());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while t.tracked_pids().is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
            t.tick(std::time::Instant::now());
        }
        let pids = t.tracked_pids();
        assert!(!pids.is_empty(), "the background sleep was not tracked");
        let root = child.id() as libc::pid_t;
        let sweep = t.finish(&mut || {
            // SAFETY: plain syscall on the process this test started.
            unsafe {
                libc::kill(root, libc::SIGKILL);
            }
        });
        let _ = child.wait();
        assert!(!sweep.left_running.is_empty());
        assert!(sweep.survivors.is_empty(), "{sweep:?}");
        let after = snapshot().unwrap();
        assert!(
            !after.iter().any(|p| pids.contains(&p.pid) && !p.zombie),
            "a tracked process is still running"
        );
    }

    /// The shell starts a background sleep and exits at once: the sleep is an orphan
    /// of init with no relation to the command except what it inherited. Returns what
    /// the final sweep found, and the orphan's pid.
    fn orphan_sweep(scrub_env: bool, tracker_dir: &Path, run_dir: &Path) -> (Sweep, u32) {
        let pidfile = run_dir.join("pid");
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "sleep 30 & echo $! > pid"])
            .current_dir(run_dir);
        if scrub_env {
            cmd.env_clear().env("PATH", "/usr/bin:/bin");
        } else {
            cmd.env(MARKER_VAR, "unit-orphan");
        }
        let mut child = cmd.spawn().unwrap();
        let mut t = Tracker::new(child.id(), "unit-orphan", tracker_dir);
        let _ = child.wait();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let orphan = loop {
            if let Some(pid) = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(std::time::Instant::now() < deadline, "no pid written");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        // The pid file is written between fork and exec. While the kernel swaps the
        // process image, its environment cannot be read, so a sweep that lands in
        // that window misses the marker. Wait until the orphan has become `sleep`.
        #[cfg(target_os = "linux")]
        {
            let comm = std::path::PathBuf::from(format!("/proc/{orphan}/comm"));
            while matches!(
                std::fs::read_to_string(&comm).map(|c| c.trim() != "sleep"),
                Ok(true)
            ) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the orphan never started `sleep`"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        (t.finish(&mut || {}), orphan)
    }

    // Linux only: the environment of Apple platform binaries (`/bin/sleep`) is hidden
    // from other processes, so the marker cannot be read there.
    #[cfg(target_os = "linux")]
    #[test]
    fn marker_finds_an_orphan_that_left_the_process_tree() {
        let run = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let (sweep, orphan) = orphan_sweep(false, elsewhere.path(), run.path());
        assert!(
            sweep.left_running.iter().any(|p| p.pid == orphan),
            "the orphan {orphan} was not found by its marker: {sweep:?}"
        );
        assert!(sweep.survivors.is_empty(), "{sweep:?}");
    }

    #[test]
    fn working_directory_finds_an_orphan_that_scrubbed_its_environment() {
        let run = tempfile::tempdir().unwrap();
        let (sweep, orphan) = orphan_sweep(true, run.path(), run.path());
        assert!(
            sweep.left_running.iter().any(|p| p.pid == orphan),
            "the orphan {orphan} was not found by its working directory: {sweep:?}"
        );
        assert!(sweep.survivors.is_empty(), "{sweep:?}");
    }

    #[test]
    fn an_orphan_outside_the_working_directory_with_no_marker_is_not_claimed() {
        let run = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let (sweep, orphan) = orphan_sweep(true, elsewhere.path(), run.path());
        assert!(
            !sweep.left_running.iter().any(|p| p.pid == orphan),
            "an unrelated process was claimed: {sweep:?}"
        );
        // SAFETY: plain syscall on the sleep this test started.
        unsafe {
            libc::kill(orphan as libc::pid_t, libc::SIGKILL);
        }
    }
}
