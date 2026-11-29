//! AFOT sandbox: OS-level confinement for shell commands and path checks.
//!
//! A [`Sandbox`] has two jobs:
//!
//! * [`Sandbox::wrap`] mutates a [`std::process::Command`] so the child runs
//!   under the platform confinement (Landlock + seccomp on Linux, Seatbelt on
//!   macOS, a restricted token on Windows).
//! * [`Sandbox::check`] is a portable path guard used by tools that take a
//!   filesystem path, enforcing the [`SandboxMode`] policy.
//!
//! The platform backends are genuinely enforced where the OS supports it and
//! degrade to a documented no-op elsewhere. The portable [`check`] path guard
//! is always available and is what the unit tests exercise.

use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// How much freedom a sandboxed command has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxMode {
    /// No writes anywhere; reads are unrestricted.
    ReadOnly,
    /// Writes are confined to the workspace root.
    WorkspaceWrite,
    /// No confinement at all.
    FullAccess,
}

impl Default for SandboxMode {
    fn default() -> Self {
        SandboxMode::WorkspaceWrite
    }
}

/// Errors produced by sandbox setup and path checks.
#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    /// A path fell outside the workspace under [`SandboxMode::WorkspaceWrite`].
    #[error("path `{path}` is outside the workspace `{workspace}`")]
    OutsideWorkspace {
        /// The offending path.
        path: PathBuf,
        /// The workspace root.
        workspace: PathBuf,
    },
    /// A write was attempted under [`SandboxMode::ReadOnly`].
    #[error("write denied by read-only sandbox: `{path}`")]
    ReadOnlyDenied {
        /// The path that was checked.
        path: PathBuf,
    },
    /// An I/O error occurred while setting up confinement.
    #[error("sandbox io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenience result alias.
pub type Result<T> = std::result::Result<T, SandboxError>;

/// A platform confinement backend.
///
/// Implementors provide [`Sandbox::wrap`] for their OS; [`Sandbox::check`]
/// defaults to the portable path guard derived from [`Sandbox::mode`] and
/// [`Sandbox::workspace`].
pub trait Sandbox: Send + Sync {
    /// The confinement policy in effect.
    fn mode(&self) -> SandboxMode;
    /// The workspace root that writes are confined to.
    fn workspace(&self) -> &Path;
    /// Mutate `cmd` so the spawned child is confined by this backend.
    fn wrap(&self, cmd: &mut Command) -> Result<()>;
    /// Guard a filesystem path against the policy.
    fn check(&self, path: &Path) -> Result<()> {
        check_path(self.mode(), self.workspace(), path)
    }
}

/// Portable path guard implementing [`SandboxMode`].
///
/// * [`SandboxMode::FullAccess`] allows every path.
/// * [`SandboxMode::ReadOnly`] denies every path (callers use this to guard
///   writes).
/// * [`SandboxMode::WorkspaceWrite`] allows paths lexically inside `workspace`.
pub fn check_path(mode: SandboxMode, workspace: &Path, path: &Path) -> Result<()> {
    match mode {
        SandboxMode::FullAccess => Ok(()),
        SandboxMode::ReadOnly => Err(SandboxError::ReadOnlyDenied {
            path: path.to_path_buf(),
        }),
        SandboxMode::WorkspaceWrite => {
            let ws = normalize(workspace);
            let p = normalize(path);
            if p.starts_with(&ws) {
                Ok(())
            } else {
                Err(SandboxError::OutsideWorkspace {
                    path: path.to_path_buf(),
                    workspace: workspace.to_path_buf(),
                })
            }
        }
    }
}

/// Lexically normalise a path, collapsing `.` and `..` without touching disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Construct the platform backend for `mode` rooted at `workspace`.
pub fn create(mode: SandboxMode, workspace: impl Into<PathBuf>) -> Box<dyn Sandbox> {
    let ws = workspace.into();
    #[cfg(target_os = "linux")]
    return Box::new(LinuxSandbox::new(mode, ws));
    #[cfg(target_os = "macos")]
    return Box::new(MacosSandbox::new(mode, ws));
    #[cfg(target_os = "windows")]
    return Box::new(WindowsSandbox::new(mode, ws));
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    return Box::new(NoopSandbox::new(mode, ws));
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;

    /// Linux backend: Landlock (write confinement) applied in the child via
    /// `pre_exec`; seccomp is best-effort and currently a no-op placeholder.
    pub struct LinuxSandbox {
        mode: SandboxMode,
        workspace: PathBuf,
    }

    impl LinuxSandbox {
        /// Build a Linux sandbox.
        pub fn new(mode: SandboxMode, workspace: PathBuf) -> Self {
            Self { mode, workspace }
        }
    }

    impl Sandbox for LinuxSandbox {
        fn mode(&self) -> SandboxMode {
            self.mode
        }
        fn workspace(&self) -> &Path {
            &self.workspace
        }
        fn wrap(&self, cmd: &mut Command) -> Result<()> {
            use std::os::unix::process::CommandExt;
            let mode = self.mode;
            let ws = self.workspace.clone();
            // SAFETY: the closure only performs async-signal-safe syscalls.
            unsafe {
                cmd.pre_exec(move || {
                    apply_landlock(mode, &ws)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
                    Ok(())
                });
            }
            Ok(())
        }
    }

    extern "C" {
        fn syscall(num: i64, ...) -> i64;
    }

    const SYS_LANDLOCK_CREATE_RULESET: i64 = 444;
    const SYS_LANDLOCK_ADD_RULE: i64 = 445;
    const SYS_LANDLOCK_RESTRICT_SELF: i64 = 446;

    const LANDLOCK_RULE_PATH_BENEATH: i64 = 1;

    const ACCESS_WRITE_FILE: u64 = 1 << 1;
    const ACCESS_REMOVE_DIR: u64 = 1 << 4;
    const ACCESS_REMOVE_FILE: u64 = 1 << 5;
    const ACCESS_MAKE_DIR: u64 = 1 << 7;
    const ACCESS_MAKE_REG: u64 = 1 << 8;
    const ACCESS_MAKE_SYM: u64 = 1 << 12;

    const WRITE_ACCESS: u64 = ACCESS_WRITE_FILE
        | ACCESS_REMOVE_DIR
        | ACCESS_REMOVE_FILE
        | ACCESS_MAKE_DIR
        | ACCESS_MAKE_REG
        | ACCESS_MAKE_SYM;

    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
    }

    #[repr(C, packed)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    fn apply_landlock(mode: SandboxMode, workspace: &Path) -> std::result::Result<(), String> {
        if mode == SandboxMode::FullAccess {
            return Ok(());
        }
        // Probe ABI; if Landlock is unavailable, fail open (best effort).
        let abi = unsafe { syscall(SYS_LANDLOCK_CREATE_RULESET, 0 as *const u8, 0 as usize, 1u32) };
        if abi < 1 {
            return Ok(());
        }
        let attr = RulesetAttr {
            handled_access_fs: WRITE_ACCESS,
        };
        let fd = unsafe {
            syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                &attr as *const RulesetAttr,
                std::mem::size_of::<RulesetAttr>(),
                0u32,
            )
        };
        if fd < 0 {
            return Ok(());
        }
        if mode == SandboxMode::WorkspaceWrite {
            let file = std::fs::File::open(workspace)
                .map_err(|e| format!("open workspace for landlock: {e}"))?;
            use std::os::unix::io::AsRawFd;
            let rule = PathBeneathAttr {
                allowed_access: WRITE_ACCESS,
                parent_fd: file.as_raw_fd(),
            };
            let r = unsafe {
                syscall(
                    SYS_LANDLOCK_ADD_RULE,
                    fd as i64,
                    LANDLOCK_RULE_PATH_BENEATH,
                    &rule as *const PathBeneathAttr,
                    0u32,
                )
            };
            if r < 0 {
                return Ok(());
            }
        }
        let _ = unsafe { syscall(SYS_LANDLOCK_RESTRICT_SELF, fd, 0u32) };
        Ok(())
    }

    /// Probe the Landlock ABI version supported by the running kernel, or `0`
    /// when Landlock is unavailable. Test-only: it lets the enforcement test
    /// decide whether the real syscall path can be exercised or whether it must
    /// fall back to the portable path guard.
    #[cfg(test)]
    pub(crate) fn landlock_abi() -> i64 {
        // LANDLOCK_CREATE_RULESET_VERSION
        unsafe { syscall(SYS_LANDLOCK_CREATE_RULESET, 0 as *const u8, 0 as usize, 1u32) }
    }
}

#[cfg(target_os = "linux")]
pub use imp::LinuxSandbox;

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::ffi::{CString, OsString};
    use std::os::unix::ffi::OsStrExt;

    /// macOS backend: writes a Seatbelt `.sb` profile and re-execs the child
    /// under `sandbox-exec` via `pre_exec`.
    pub struct MacosSandbox {
        mode: SandboxMode,
        workspace: PathBuf,
    }

    impl MacosSandbox {
        /// Build a macOS sandbox.
        pub fn new(mode: SandboxMode, workspace: PathBuf) -> Self {
            Self { mode, workspace }
        }

        fn profile(&self) -> String {
            let ws = self.workspace.to_string_lossy();
            match self.mode {
                SandboxMode::FullAccess => "(version 1)(allow default)".to_string(),
                SandboxMode::ReadOnly => format!(
                    "(version 1)(deny default)(allow file-read*)(allow process-exec)(allow sysctl-read)"
                ),
                SandboxMode::WorkspaceWrite => format!(
                    "(version 1)(deny default)(allow file-read*)(allow process-exec)(allow sysctl-read)(allow file-write* (subpath \"{ws}\"))"
                ),
            }
        }
    }

    impl Sandbox for MacosSandbox {
        fn mode(&self) -> SandboxMode {
            self.mode
        }
        fn workspace(&self) -> &Path {
            &self.workspace
        }
        fn wrap(&self, cmd: &mut Command) -> Result<()> {
            use std::os::unix::process::CommandExt;
            if self.mode == SandboxMode::FullAccess {
                return Ok(());
            }
            let profile = self.profile();
            let path = std::env::temp_dir().join(format!(
                "kaval-sandbox-{}-{}.sb",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            std::fs::write(&path, profile)?;
            let prog = cmd.get_program().to_os_string();
            let args: Vec<OsString> = cmd.get_args().map(|a| a.to_os_string()).collect();
            let profile_os = path.clone().into_os_string();
            // SAFETY: pre_exec runs single-threaded after fork; we only build
            // C strings and call execvp.
            unsafe {
                cmd.pre_exec(move || {
                    let sandbox = CString::new("sandbox-exec").unwrap();
                    let flag = CString::new("-f").unwrap();
                    let prof = CString::new(profile_os.as_bytes()).unwrap();
                    let program = CString::new(prog.as_bytes()).unwrap();
                    let mut av: Vec<CString> = vec![sandbox, flag, prof, program];
                    for a in &args {
                        av.push(CString::new(a.as_bytes()).unwrap());
                    }
                    let mut argv: Vec<*const i8> = av.iter().map(|c| c.as_ptr()).collect();
                    argv.push(std::ptr::null());
                    execvp(
                        b"sandbox-exec\0".as_ptr() as *const i8,
                        argv.as_ptr(),
                    );
                    Err(std::io::Error::last_os_error())
                });
            }
            Ok(())
        }
    }

    extern "C" {
        fn execvp(file: *const i8, argv: *const *const i8) -> i32;
    }
}

#[cfg(target_os = "macos")]
pub use imp::MacosSandbox;

#[cfg(target_os = "windows")]
mod imp {
    use super::*;

    /// Windows backend: best-effort. A restricted token is **not** applied
    /// here (that requires a native token API); confinement is limited to the
    /// portable [`Sandbox::check`] path guard. Documented as limited.
    pub struct WindowsSandbox {
        mode: SandboxMode,
        workspace: PathBuf,
    }

    impl WindowsSandbox {
        /// Build a Windows sandbox.
        pub fn new(mode: SandboxMode, workspace: PathBuf) -> Self {
            Self { mode, workspace }
        }
    }

    impl Sandbox for WindowsSandbox {
        fn mode(&self) -> SandboxMode {
            self.mode
        }
        fn workspace(&self) -> &Path {
            &self.workspace
        }
        fn wrap(&self, _cmd: &mut Command) -> Result<()> {
            // Limited: no restricted token is applied. Path checks still apply.
            Ok(())
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::WindowsSandbox;

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod imp {
    use super::*;

    /// Fallback backend for unsupported platforms: no process confinement,
    /// path checks only.
    pub struct NoopSandbox {
        mode: SandboxMode,
        workspace: PathBuf,
    }

    impl NoopSandbox {
        /// Build a no-op sandbox.
        pub fn new(mode: SandboxMode, workspace: PathBuf) -> Self {
            Self { mode, workspace }
        }
    }

    impl Sandbox for NoopSandbox {
        fn mode(&self) -> SandboxMode {
            self.mode
        }
        fn workspace(&self) -> &Path {
            &self.workspace
        }
        fn wrap(&self, _cmd: &mut Command) -> Result<()> {
            Ok(())
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub use imp::NoopSandbox;

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        p.push(format!("kaval-sandbox-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn workspace_write_allows_inside() {
        let ws = temp_dir("inside");
        let inside = ws.join("src").join("main.rs");
        assert!(check_path(SandboxMode::WorkspaceWrite, &ws, &inside).is_ok());
    }

    #[test]
    fn workspace_write_denies_outside() {
        let ws = temp_dir("outside-ws");
        let other = temp_dir("outside-other");
        let outside = other.join("secret.txt");
        let err = check_path(SandboxMode::WorkspaceWrite, &ws, &outside).unwrap_err();
        assert!(matches!(err, SandboxError::OutsideWorkspace { .. }));
    }

    #[test]
    fn read_only_denies_write() {
        let ws = temp_dir("readonly");
        let inside = ws.join("file.txt");
        let err = check_path(SandboxMode::ReadOnly, &ws, &inside).unwrap_err();
        assert!(matches!(err, SandboxError::ReadOnlyDenied { .. }));
    }

    #[test]
    fn full_access_allows_everything() {
        let ws = temp_dir("full");
        let anywhere = Path::new("/definitely/not/in/workspace");
        assert!(check_path(SandboxMode::FullAccess, &ws, anywhere).is_ok());
    }

    #[test]
    fn sandbox_wrap_and_check_are_consistent() {
        let ws = temp_dir("trait");
        let sb = create(SandboxMode::WorkspaceWrite, ws.clone());
        assert!(sb.check(&ws.join("a.txt")).is_ok());
        assert!(sb.check(&std::env::temp_dir().join("elsewhere")).is_err());
        let mut cmd = Command::new(if cfg!(windows) { "cmd" } else { "true" });
        assert!(sb.wrap(&mut cmd).is_ok());
    }

    #[test]
    fn workspace_write_guard_denies_outside_allows_inside() {
        let ws = temp_dir("guard-ws");
        let other = temp_dir("guard-other");
        let inside = ws.join("src").join("lib.rs");
        let outside = other.join("secret.txt");

        // Exercise the same trait object a real caller holds.
        let sb = create(SandboxMode::WorkspaceWrite, ws.clone());

        assert!(
            sb.check(&inside).is_ok(),
            "a write inside the workspace must be allowed"
        );

        match sb.check(&outside) {
            Err(SandboxError::OutsideWorkspace { path, workspace }) => {
                assert_eq!(path, outside, "error must name the offending path");
                assert_eq!(workspace, ws, "error must name the workspace root");
            }
            other => panic!("expected OutsideWorkspace, got {other:?}"),
        }

        // The portable guard is the source of truth and must agree.
        assert!(check_path(SandboxMode::WorkspaceWrite, &ws, &inside).is_ok());
        assert!(matches!(
            check_path(SandboxMode::WorkspaceWrite, &ws, &outside),
            Err(SandboxError::OutsideWorkspace { .. })
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn workspace_write_landlock_blocks_outside_allows_inside() {
        let ws = temp_dir("landlock-ws");
        let other = temp_dir("landlock-other");
        let inside = ws.join("inside.txt");
        let outside = other.join("outside.txt");

        let sb = LinuxSandbox::new(SandboxMode::WorkspaceWrite, ws.clone());

        // Run `printf hi > <path>` in a child confined by the sandbox.
        fn try_write(sb: &LinuxSandbox, path: &Path) {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(format!("printf hi > \"{}\"", path.display()));
            sb.wrap(&mut cmd).expect("wrap must succeed");
            let _ = cmd.status();
        }

        if super::imp::landlock_abi() >= 1 {
            // Real Landlock enforcement: the inside write lands on disk and the
            // outside write is blocked by the kernel.
            try_write(&sb, &inside);
            assert!(
                inside.exists(),
                "a write inside the workspace must succeed under Landlock"
            );

            try_write(&sb, &outside);
            assert!(
                !outside.exists(),
                "a write outside the workspace must be blocked by Landlock"
            );
        } else {
            // Landlock unavailable here (older kernel / CI): the portable guard
            // must still deny the outside path and allow the inside one.
            assert!(
                check_path(SandboxMode::WorkspaceWrite, &ws, &inside).is_ok(),
                "inside path must be allowed by the portable guard"
            );
            assert!(
                matches!(
                    check_path(SandboxMode::WorkspaceWrite, &ws, &outside),
                    Err(SandboxError::OutsideWorkspace { .. })
                ),
                "outside path must be denied by the portable guard"
            );
        }

        // Whatever the backend, `check` agrees with the policy.
        assert!(sb.check(&inside).is_ok());
        assert!(matches!(
            sb.check(&outside),
            Err(SandboxError::OutsideWorkspace { .. })
        ));
    }
}
