//! What an agent's extension may learn about the agent's processes.
//!
//! A WASM extension cannot see processes. An agent's manifest entry may ask Zed for named
//! environment variables and for the files each process holds open under its `read_dirs`;
//! this module reads exactly those (plus the argument list) for the agent's process and its
//! descendants. Nothing else about a process leaves it, and a process that cannot be read
//! gives empty lists rather than an error.

use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    path::{Path, PathBuf},
};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// The most open files reported per process.
pub const MAX_OPEN_FILES: usize = 64;
/// The most processes reported: the agent and its first descendants.
const MAX_PROCESSES: usize = 32;

/// One process of an agent's tree, with only what its manifest entry asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentProcess {
    pub pid: u32,
    /// The program first.
    pub argv: Vec<String>,
    /// Only the variables the manifest names that are set.
    pub env: Vec<(String, String)>,
    /// Open files under the manifest's `read_dirs`, when it asks for them.
    pub open_files: Vec<String>,
}

/// What the manifests of the extensions for one agent ask to read from its processes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessWants {
    /// Names of environment variables.
    pub env: Vec<String>,
    /// Absolute directories; only open files under them are reported.
    pub read_dirs: Vec<PathBuf>,
    pub open_files: bool,
    pub argv: bool,
}

impl ProcessWants {
    /// Whether nothing is asked, so no process is read at all.
    pub fn is_empty(&self) -> bool {
        self.env.is_empty() && !self.open_files && !self.argv
    }

    /// Adds what `other` asks for.
    pub fn merge(&mut self, other: &ProcessWants) {
        for name in &other.env {
            if !self.env.contains(name) {
                self.env.push(name.clone());
            }
        }
        for dir in &other.read_dirs {
            if !self.read_dirs.contains(dir) {
                self.read_dirs.push(dir.clone());
            }
        }
        self.open_files |= other.open_files;
        self.argv |= other.argv;
    }
}

/// The process `root` and its descendants, with what `wants` asks for. Empty when nothing
/// is asked or `root` is gone.
pub fn collect(root: u32, wants: &ProcessWants) -> Vec<AgentProcess> {
    if wants.is_empty() {
        return Vec::new();
    }
    let mut refresh = ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::Always)
        .without_tasks();
    if !wants.env.is_empty() {
        refresh = refresh.with_environ(UpdateKind::Always);
    }
    // A fresh `System` per read, dropped at the end, so no procfs handles are kept.
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);

    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, process) in system.processes() {
        if let Some(parent) = process.parent() {
            children
                .entry(parent.as_u32())
                .or_default()
                .push(pid.as_u32());
        }
    }
    for list in children.values_mut() {
        list.sort_unstable();
    }

    process_tree(&children, root, MAX_PROCESSES)
        .into_iter()
        .filter_map(|pid| {
            let process = system.process(Pid::from_u32(pid))?;
            Some(AgentProcess {
                pid,
                argv: process
                    .cmd()
                    .iter()
                    .filter_map(|arg| arg.to_str().map(ToOwned::to_owned))
                    .collect(),
                env: filter_env(process.environ(), &wants.env),
                open_files: if wants.open_files {
                    open_files_under(pid, &wants.read_dirs)
                } else {
                    Vec::new()
                },
            })
        })
        .collect()
}

/// `root` first, then its descendants breadth first, at most `limit` of them.
fn process_tree(children: &HashMap<u32, Vec<u32>>, root: u32, limit: usize) -> Vec<u32> {
    let mut found = vec![root];
    let mut queue = VecDeque::from([root]);
    while let Some(pid) = queue.pop_front() {
        for &child in children.get(&pid).into_iter().flatten() {
            if found.len() >= limit {
                return found;
            }
            if !found.contains(&child) {
                found.push(child);
                queue.push_back(child);
            }
        }
    }
    found
}

/// The `NAME=value` entries of `environ` whose name is in `names`, in the order of `names`.
fn filter_env(environ: &[OsString], names: &[String]) -> Vec<(String, String)> {
    names
        .iter()
        .filter_map(|name| {
            environ.iter().find_map(|entry| {
                let (key, value) = entry.to_str()?.split_once('=')?;
                (key == name).then(|| (key.to_owned(), value.to_owned()))
            })
        })
        .collect()
}

fn open_files_under(pid: u32, read_dirs: &[PathBuf]) -> Vec<String> {
    keep_under(list_open_files(pid), read_dirs)
}

/// The paths under one of `read_dirs`, each once, at most [`MAX_OPEN_FILES`].
fn keep_under(paths: Vec<PathBuf>, read_dirs: &[PathBuf]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for path in paths {
        if kept.len() >= MAX_OPEN_FILES {
            break;
        }
        if !read_dirs.iter().any(|dir| is_under(&path, dir)) {
            continue;
        }
        if let Some(path) = path.to_str()
            && !kept.iter().any(|kept| kept == path)
        {
            kept.push(path.to_owned());
        }
    }
    kept
}

/// Whether `path` is inside `dir`, by whole components and without `..`.
fn is_under(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir)
        && path != dir
        && path
            .components()
            .all(|component| !matches!(component, std::path::Component::ParentDir))
}

#[cfg(target_os = "linux")]
fn list_open_files(pid: u32) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .collect()
}

/// Mirrors of `struct vinfo_stat`, `vnode_info`, `vnode_info_path`, `proc_fileinfo` and
/// `vnode_fdinfowithpath` from the SDK's `sys/proc_info.h`, which the libc crate does not bind.
#[cfg(target_os = "macos")]
mod vnode_info {
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct ProcFileInfo {
        pub fi_openflags: u32,
        pub fi_status: u32,
        pub fi_offset: i64,
        pub fi_type: i32,
        pub fi_guardflags: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct VinfoStat {
        pub vst_dev: u32,
        pub vst_mode: u16,
        pub vst_nlink: u16,
        pub vst_ino: u64,
        pub vst_uid: u32,
        pub vst_gid: u32,
        pub vst_atime: i64,
        pub vst_atimensec: i64,
        pub vst_mtime: i64,
        pub vst_mtimensec: i64,
        pub vst_ctime: i64,
        pub vst_ctimensec: i64,
        pub vst_birthtime: i64,
        pub vst_birthtimensec: i64,
        pub vst_size: i64,
        pub vst_blocks: i64,
        pub vst_blksize: i32,
        pub vst_flags: u32,
        pub vst_gen: u32,
        pub vst_rdev: u32,
        pub vst_qspare: [i64; 2],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct VnodeInfo {
        pub vi_stat: VinfoStat,
        pub vi_type: i32,
        pub vi_pad: i32,
        /// `fsid_t`: `int32_t val[2]`.
        pub vi_fsid: [i32; 2],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct VnodeInfoPath {
        pub vip_vi: VnodeInfo,
        pub vip_path: [u8; libc::MAXPATHLEN as usize],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct VnodeFdInfoWithPath {
        pub pfi: ProcFileInfo,
        pub pvip: VnodeInfoPath,
    }

    const _: () = assert!(size_of::<ProcFileInfo>() == 24);
    const _: () = assert!(size_of::<VinfoStat>() == 136);
    const _: () = assert!(size_of::<VnodeInfo>() == 152);
    const _: () = assert!(size_of::<VnodeFdInfoWithPath>() == 1200);
}

#[cfg(target_os = "macos")]
fn list_open_files(pid: u32) -> Vec<PathBuf> {
    use vnode_info::VnodeFdInfoWithPath;

    // `PROC_PIDFDVNODEPATHINFO` from `sys/proc_info.h`; the libc crate does not define it.
    const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;

    let pid = pid as libc::c_int;
    let entry_size = std::mem::size_of::<libc::proc_fdinfo>();
    // SAFETY: a null buffer of size 0 only asks for the size the list needs.
    let needed =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return Vec::new();
    }
    // Room for descriptors opened between the two calls.
    let mut fds = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0,
        };
        needed as usize / entry_size + 16
    ];
    // SAFETY: `fds` is a live buffer of the size passed.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            (fds.len() * entry_size) as libc::c_int,
        )
    };
    if written <= 0 {
        return Vec::new();
    }
    fds.truncate(written as usize / entry_size);

    let mut paths = Vec::new();
    for fd in fds
        .iter()
        .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
    {
        // SAFETY: the struct is plain integers and bytes, for which all zeroes is valid.
        let mut info: VnodeFdInfoWithPath = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is a live buffer of the size passed.
        let filled = unsafe {
            libc::proc_pidfdinfo(
                pid,
                fd.proc_fd,
                PROC_PIDFDVNODEPATHINFO,
                (&mut info as *mut VnodeFdInfoWithPath).cast(),
                size_of::<VnodeFdInfoWithPath>() as libc::c_int,
            )
        };
        if filled < size_of::<VnodeFdInfoWithPath>() as libc::c_int {
            continue;
        }
        let path = &info.pvip.vip_path[..];
        let end = path
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(path.len());
        if let Ok(path) = std::str::from_utf8(&path[..end])
            && !path.is_empty()
        {
            paths.push(PathBuf::from(path));
        }
    }
    paths
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn list_open_files(_pid: u32) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(entries: &[&str]) -> Vec<OsString> {
        entries.iter().map(OsString::from).collect()
    }

    #[test]
    fn env_keeps_only_the_named_variables_that_are_set() {
        let environ = os(&["HOME=/Users/a", "TOKEN=secret", "CONV=abc=def", "NOEQUALS"]);
        let names = vec!["CONV".to_owned(), "MISSING".to_owned(), "HOME".to_owned()];
        assert_eq!(
            filter_env(&environ, &names),
            vec![
                ("CONV".to_owned(), "abc=def".to_owned()),
                ("HOME".to_owned(), "/Users/a".to_owned()),
            ]
        );
        assert!(filter_env(&environ, &[]).is_empty());
    }

    #[test]
    fn open_files_are_limited_to_the_read_dirs() {
        let read_dirs = vec![PathBuf::from("/home/a/.gemini/antigravity-cli")];
        let paths = vec![
            PathBuf::from("/home/a/.gemini/antigravity-cli/locks/1.lock"),
            PathBuf::from("/home/a/.gemini/antigravity-cli-other/x"),
            PathBuf::from("/home/a/.gemini/antigravity-cli/../secrets"),
            PathBuf::from("/etc/passwd"),
            PathBuf::from("/home/a/.gemini/antigravity-cli/locks/1.lock"),
            PathBuf::from("/home/a/.gemini/antigravity-cli"),
        ];
        assert_eq!(
            keep_under(paths, &read_dirs),
            vec!["/home/a/.gemini/antigravity-cli/locks/1.lock".to_owned()]
        );
    }

    #[test]
    fn open_files_are_capped() {
        let read_dirs = vec![PathBuf::from("/d")];
        let paths = (0..100).map(|n| PathBuf::from(format!("/d/{n}"))).collect();
        assert_eq!(keep_under(paths, &read_dirs).len(), MAX_OPEN_FILES);
    }

    #[test]
    fn tree_lists_the_agent_first_then_descendants_up_to_the_limit() {
        let children = HashMap::from([(1, vec![2, 3]), (2, vec![4]), (4, vec![5]), (9, vec![10])]);
        assert_eq!(process_tree(&children, 1, 10), vec![1, 2, 3, 4, 5]);
        assert_eq!(process_tree(&children, 1, 3), vec![1, 2, 3]);
        assert_eq!(process_tree(&children, 7, 3), vec![7]);
    }

    #[test]
    fn merged_wants_have_no_duplicates() {
        let mut wants = ProcessWants {
            env: vec!["A".to_owned()],
            read_dirs: vec![PathBuf::from("/d")],
            open_files: false,
            argv: false,
        };
        wants.merge(&ProcessWants {
            env: vec!["A".to_owned(), "B".to_owned()],
            read_dirs: vec![PathBuf::from("/d")],
            open_files: true,
            argv: false,
        });
        assert_eq!(wants.env, vec!["A".to_owned(), "B".to_owned()]);
        assert_eq!(wants.read_dirs.len(), 1);
        assert!(wants.open_files && !wants.is_empty());
        assert!(ProcessWants::default().is_empty());
        assert!(!ProcessWants {
            argv: true,
            ..ProcessWants::default()
        }
        .is_empty());
    }
}
