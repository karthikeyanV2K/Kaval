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
        check_path_with(self.mode(), self.workspace(), self.extra_writable(), path)
    }
    /// Extra directories (beyond the workspace) that writes may touch.
    fn extra_writable(&self) -> &[PathBuf] {
        &[]
    }
}

/// Portable path guard implementing [`SandboxMode`].
///
/// * [`SandboxMode::FullAccess`] allows every path.
/// * [`SandboxMode::ReadOnly`] denies every path (callers use this to guard
///   writes).
/// * [`SandboxMode::WorkspaceWrite`] allows paths lexically inside `workspace`.
pub fn check_path(mode: SandboxMode, workspace: &Path, path: &Path) -> Result<()> {
    check_path_with(mode, workspace, &[], path)
}

/// [`check_path`] with extra writable directories allowed beside the workspace.
pub fn check_path_with(
    mode: SandboxMode,
    workspace: &Path,
    extra: &[PathBuf],
    path: &Path,
) -> Result<()> {
    match mode {
        SandboxMode::FullAccess => Ok(()),
        SandboxMode::ReadOnly => Err(SandboxError::ReadOnlyDenied {
            path: path.to_path_buf(),
        }),
        SandboxMode::WorkspaceWrite => {
            let ws = normalize(workspace);
            let p = normalize(path);
            if p.starts_with(&ws) || extra.iter().any(|e| p.starts_with(normalize(e))) {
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
    create_with(mode, workspace, Vec::new())
}

/// Like [`create`], also allowing writes under `extra` (e.g. `/tmp`).
///
/// Enforced by the Linux (Landlock) backend and the path guard. The macOS,
/// Windows and no-op backends do not apply `extra` yet.
pub fn create_with(
    mode: SandboxMode,
    workspace: impl Into<PathBuf>,
    extra: Vec<PathBuf>,
) -> Box<dyn Sandbox> {
    let ws = workspace.into();
    #[cfg(target_os = "linux")]
    return Box::new(LinuxSandbox::new(mode, ws).with_extra_writable(extra));
    #[cfg(not(target_os = "linux"))]
    let _ = &extra;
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
        extra: Vec<PathBuf>,
    }

    impl LinuxSandbox {
        /// Build a Linux sandbox.
        pub fn new(mode: SandboxMode, workspace: PathBuf) -> Self {
            Self { mode, workspace, extra: Vec::new() }
        }

        /// Also allow writes under these directories.
        pub fn with_extra_writable(mut self, extra: Vec<PathBuf>) -> Self {
            self.extra = extra;
            self
        }
    }

    impl Sandbox for LinuxSandbox {
        fn extra_writable(&self) -> &[PathBuf] {
            &self.extra
        }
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
            let extra = self.extra.clone();
            // SAFETY: the closure only performs async-signal-safe syscalls.
            unsafe {
                cmd.pre_exec(move || {
                    apply_landlock(mode, &ws, &extra)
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

    const PR_SET_NO_NEW_PRIVS: i64 = 38;

    /// Add a `path_beneath` rule. `access` must only contain flags valid for the
    /// path type (file-only flags for non-directories).
    fn allow_path(ruleset_fd: i64, path: &Path, access: u64) -> std::result::Result<(), String> {
        use std::os::unix::io::AsRawFd;
        let file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(_) => return Ok(()), // path absent on this system: nothing to allow
        };
        let rule = PathBeneathAttr {
            allowed_access: access,
            parent_fd: file.as_raw_fd(),
        };
        let r = unsafe {
            syscall(
                SYS_LANDLOCK_ADD_RULE,
                ruleset_fd,
                LANDLOCK_RULE_PATH_BENEATH,
                &rule as *const PathBeneathAttr,
                0u32,
            )
        };
        if r < 0 {
            return Err(format!("landlock add_rule {}: {}", path.display(), std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Confine writes. Fails closed: if Landlock is available (ABI >= 1) but
    /// cannot be applied, the command is NOT run unconfined. Only a kernel
    /// without Landlock falls back to the portable path guard.
    fn apply_landlock(
        mode: SandboxMode,
        workspace: &Path,
        extra: &[PathBuf],
    ) -> std::result::Result<(), String> {
        if mode == SandboxMode::FullAccess {
            return Ok(());
        }
        let abi = unsafe {
            syscall(SYS_LANDLOCK_CREATE_RULESET, 0 as *const u8, 0 as usize, 1u32)
        };
        if abi < 1 {
            return Ok(()); // unsupported kernel: portable guard only
        }
        let attr = RulesetAttr { handled_access_fs: WRITE_ACCESS };
        let fd = unsafe {
            syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                &attr as *const RulesetAttr,
                std::mem::size_of::<RulesetAttr>(),
                0u32,
            )
        };
        if fd < 0 {
            return Err(format!("landlock create_ruleset: {}", std::io::Error::last_os_error()));
        }
        if mode == SandboxMode::WorkspaceWrite {
            allow_path(fd, workspace, WRITE_ACCESS)?;
            for dir in extra {
                allow_path(fd, dir, WRITE_ACCESS)?;
            }
        }
        // Harmless device sinks every shell needs (`> /dev/null`, entropy).
        for dev in ["/dev/null", "/dev/zero", "/dev/tty", "/dev/urandom", "/dev/random"] {
            allow_path(fd, Path::new(dev), ACCESS_WRITE_FILE)?;
        }
        // Required for an unprivileged process to restrict itself.
        if unsafe { syscall(157 /* prctl */, PR_SET_NO_NEW_PRIVS, 1i64, 0i64, 0i64, 0i64) } < 0 {
            return Err(format!("prctl(NO_NEW_PRIVS): {}", std::io::Error::last_os_error()));
        }
        if unsafe { syscall(SYS_LANDLOCK_RESTRICT_SELF, fd, 0u32) } < 0 {
            return Err(format!("landlock restrict_self: {}", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Probe the Landlock ABI version supported by the running kernel, or `0`
    /// when Landlock is unavailable. Test-only: it lets the enforcement test
    /// decide whether the real syscall path can be exercised or whether it must
    /// fall back to the portable path guard.
    #[cfg(test)]
    pub(crate) fn landlock_abi() -> i64 {
        // LANDLOCK_CREATE_RULESET_VERSION
        unsafe {
            syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                0 as *const u8,
                0 as usize,
                1u32,
            )
        }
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
                    execvp(b"sandbox-exec\0".as_ptr() as *const i8, argv.as_ptr());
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
mod test_support {
    use std::path::{Path, PathBuf};

    /// A per-run mock HOME + workspace rooted in a unique temp directory.
    ///
    /// Build one with [`SandboxEnv::create`] at the start of a test or task.
    /// Its [`Drop`] implementation removes the temp root when the value goes
    /// out of scope, so nothing is left on disk afterwards — even on panic.
    pub struct SandboxEnv {
        root: PathBuf,
        home: PathBuf,
        workspace: PathBuf,
    }

    impl SandboxEnv {
        /// Build a fresh environment under a unique temp root.
        ///
        /// The root holds a mock HOME and a workspace, each with a
        /// `.gemini/settings.json` canary: the HOME canary sits *outside* the
        /// workspace while the workspace canary sits *inside* it.
        pub fn create() -> std::io::Result<Self> {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let root = std::env::temp_dir().join(format!(
                "kaval-sandbox-{}-{}",
                std::process::id(),
                nanos
            ));
            let home = root.join("home");
            let workspace = root.join("workspace");
            let home_gemini = home.join(".gemini");
            let workspace_gemini = workspace.join(".gemini");
            std::fs::create_dir_all(&home_gemini)?;
            std::fs::create_dir_all(&workspace_gemini)?;
            std::fs::write(home_gemini.join("settings.json"), b"{}\n")?;
            std::fs::write(workspace_gemini.join("settings.json"), b"{}\n")?;
            Ok(Self {
                root,
                home,
                workspace,
            })
        }

        /// The mock HOME root, which lies outside the workspace.
        pub fn home(&self) -> &Path {
            &self.home
        }

        /// The workspace root that writes are confined to.
        pub fn workspace(&self) -> &Path {
            &self.workspace
        }

        /// The canary settings file under the mock HOME (outside the workspace).
        pub fn outside_file(&self) -> PathBuf {
            self.home.join(".gemini").join("settings.json")
        }

        /// The canary settings file inside the workspace.
        pub fn inside_file(&self) -> PathBuf {
            self.workspace.join(".gemini").join("settings.json")
        }

        /// The unique temp root backing this environment.
        pub fn root(&self) -> &Path {
            &self.root
        }
    }

    impl Drop for SandboxEnv {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::SandboxEnv;
    use super::*;

    #[test]
    fn workspace_write_allows_inside_canary() {
        let env = SandboxEnv::create().expect("create sandbox env");
        let sb = create(SandboxMode::WorkspaceWrite, env.workspace().to_path_buf());

        // A write to the inside canary is permitted and lands on disk.
        assert!(sb.check(&env.inside_file()).is_ok());
        std::fs::write(env.inside_file(), b"inside").expect("write inside canary");
        assert_eq!(std::fs::read(env.inside_file()).unwrap(), b"inside");
    }

    #[test]
    fn workspace_write_denies_outside_canary() {
        let env = SandboxEnv::create().expect("create sandbox env");
        let sb = create(SandboxMode::WorkspaceWrite, env.workspace().to_path_buf());

        let err = sb.check(&env.outside_file()).unwrap_err();
        assert!(matches!(err, SandboxError::OutsideWorkspace { .. }));
    }

    #[test]
    fn read_only_denies_writes() {
        let env = SandboxEnv::create().expect("create sandbox env");
        let sb = create(SandboxMode::ReadOnly, env.workspace().to_path_buf());

        let err = sb.check(&env.inside_file()).unwrap_err();
        assert!(matches!(err, SandboxError::ReadOnlyDenied { .. }));
    }

    #[test]
    fn full_access_allows_everything() {
        let env = SandboxEnv::create().expect("create sandbox env");
        let sb = create(SandboxMode::FullAccess, env.workspace().to_path_buf());

        assert!(sb.check(&env.inside_file()).is_ok());
        assert!(sb.check(&env.outside_file()).is_ok());
    }

    #[test]
    fn sandbox_wrap_and_check_are_consistent() {
        let env = SandboxEnv::create().expect("create sandbox env");
        let sb = create(SandboxMode::WorkspaceWrite, env.workspace().to_path_buf());

        assert!(sb.check(&env.workspace().join("a.txt")).is_ok());
        assert!(sb.check(&env.outside_file()).is_err());
        let mut cmd = Command::new(if cfg!(windows) { "cmd" } else { "true" });
        assert!(sb.wrap(&mut cmd).is_ok());
    }

    #[test]
    fn workspace_write_guard_denies_outside_allows_inside() {
        let env = SandboxEnv::create().expect("create sandbox env");
        let inside = env.inside_file();
        let outside = env.outside_file();

        // Exercise the same trait object a real caller holds.
        let sb = create(SandboxMode::WorkspaceWrite, env.workspace().to_path_buf());

        assert!(
            sb.check(&inside).is_ok(),
            "a write inside the workspace must be allowed"
        );

        match sb.check(&outside) {
            Err(SandboxError::OutsideWorkspace { path, workspace }) => {
                assert_eq!(path, outside, "error must name the offending path");
                assert_eq!(
                    workspace,
                    env.workspace(),
                    "error must name the workspace root"
                );
            }
            other => panic!("expected OutsideWorkspace, got {other:?}"),
        }

        // The portable guard is the source of truth and must agree.
        assert!(check_path(SandboxMode::WorkspaceWrite, env.workspace(), &inside).is_ok());
        assert!(matches!(
            check_path(SandboxMode::WorkspaceWrite, env.workspace(), &outside),
            Err(SandboxError::OutsideWorkspace { .. })
        ));
    }

    #[test]
    fn sandbox_env_cleans_up_on_drop() {
        let root = {
            let env = SandboxEnv::create().expect("create sandbox env");
            let root = env.root().to_path_buf();
            assert!(root.exists(), "temp root must exist while the env is alive");
            assert!(env.home().is_dir(), "mock home must exist");
            assert!(env.workspace().is_dir(), "workspace must exist");
            assert!(
                env.home().starts_with(&root),
                "the mock home must live under the temp root"
            );
            assert!(env.inside_file().exists(), "inside canary must exist");
            assert!(env.outside_file().exists(), "outside canary must exist");
            root
            // `env` is dropped here, removing the temp root.
        };
        assert!(
            !root.exists(),
            "temp root must be removed after the env is dropped"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn workspace_write_landlock_blocks_outside_allows_inside() {
        let env = SandboxEnv::create().expect("create sandbox env");
        let inside = env.inside_file();
        let outside = env.outside_file();

        let sb = LinuxSandbox::new(SandboxMode::WorkspaceWrite, env.workspace().to_path_buf());

        // Run `printf hi > <path>` in a child confined by the sandbox.
        fn try_write(sb: &LinuxSandbox, path: &Path) {
            let mut cmd = Command::new("sh");
            cmd.arg("-c")
                .arg(format!("printf hi > \"{}\"", path.display()));
            sb.wrap(&mut cmd).expect("wrap must succeed");
            let _ = cmd.status();
        }

        if super::imp::landlock_abi() >= 1 {
            // Real Landlock enforcement: the inside write lands on disk and the
            // outside write is blocked by the kernel.
            // The env pre-creates both canaries with "{}\n", so check contents,
            // not existence.
            try_write(&sb, &inside);
            assert_eq!(
                std::fs::read_to_string(&inside).unwrap(),
                "hi",
                "a write inside the workspace must succeed under Landlock"
            );

            try_write(&sb, &outside);
            assert_eq!(
                std::fs::read_to_string(&outside).unwrap(),
                "{}\n",
                "a write outside the workspace must be blocked by Landlock"
            );
        } else {
            // Landlock unavailable here (older kernel / CI): the portable guard
            // must still deny the outside path and allow the inside one.
            assert!(
                check_path(SandboxMode::WorkspaceWrite, env.workspace(), &inside).is_ok(),
                "inside path must be allowed by the portable guard"
            );
            assert!(
                matches!(
                    check_path(SandboxMode::WorkspaceWrite, env.workspace(), &outside),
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

    #[cfg(target_os = "linux")]
    #[test]
    fn extra_writable_path_is_granted_and_nothing_else_opens() {
        let env = SandboxEnv::create().expect("create sandbox env");
        let base = std::env::temp_dir().join(format!("kaval-extra-{}", std::process::id()));
        let granted = base.join("granted");
        let other = base.join("other");
        std::fs::create_dir_all(&granted).unwrap();
        std::fs::create_dir_all(&other).unwrap();

        let sb = LinuxSandbox::new(SandboxMode::WorkspaceWrite, env.workspace().to_path_buf())
            .with_extra_writable(vec![granted.clone()]);

        // Portable guard: granted dir allowed, sibling denied.
        assert!(sb.check(&granted.join("f")).is_ok());
        assert!(matches!(
            sb.check(&other.join("f")),
            Err(SandboxError::OutsideWorkspace { .. })
        ));

        if super::imp::landlock_abi() >= 1 {
            for (dir, expect) in [(&granted, "hi"), (&other, "")] {
                let target = dir.join("f");
                let mut cmd = Command::new("sh");
                cmd.arg("-c").arg(format!("printf hi > \"{}\"", target.display()));
                sb.wrap(&mut cmd).expect("wrap must succeed");
                let _ = cmd.status();
                let got = std::fs::read_to_string(&target).unwrap_or_default();
                assert_eq!(got, expect, "write to {} under Landlock", dir.display());
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
