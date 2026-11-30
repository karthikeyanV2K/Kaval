//! AFOT background job manager (the poller).
//!
//! Spawns external commands, tracks their state, captures a per-job log file,
//! and notifies owners when a job finishes. Automatic resume of finished jobs
//! is rate limited; [`JobManager::wake_now`] bypasses the limit.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kaval_protocol::JobState;
use tokio::sync::{broadcast, mpsc};

/// Default maximum automatic resumes allowed per rolling minute.
pub const DEFAULT_MAX_RESUMES_PER_MINUTE: usize = 6;

/// Opaque identifier for a spawned job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(pub u64);

impl std::fmt::Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "job-{}", self.0)
    }
}

/// Platform-neutral description of a command to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobCommand {
    /// Program or shell to execute.
    pub program: String,
    /// Arguments passed to `program`.
    pub args: Vec<String>,
    /// Optional working directory.
    pub cwd: Option<PathBuf>,
}

impl JobCommand {
    /// Create a command from a program and its arguments.
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
            cwd: None,
        }
    }

    /// Set the working directory.
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// Human-readable command line: the shell line itself for `sh -c <line>`,
    /// otherwise the program and its arguments.
    pub fn display(&self) -> String {
        match (self.program.as_str(), self.args.as_slice()) {
            ("sh", [flag, line]) if flag == "-c" => line.clone(),
            ("cmd", [flag, line]) if flag == "/C" => line.clone(),
            _ => std::iter::once(self.program.as_str())
                .chain(self.args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
        }
    }

    /// Build a command that runs `line` through the platform shell.
    pub fn shell(line: impl Into<String>) -> Self {
        let line = line.into();
        if cfg!(windows) {
            Self::new("cmd", vec!["/C".to_string(), line])
        } else {
            Self::new("sh", vec!["-c".to_string(), line])
        }
    }

    pub(crate) fn to_tokio_command(&self) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(&self.args);
        if let Some(dir) = &self.cwd {
            cmd.current_dir(dir);
        }
        cmd
    }
}

/// Emitted when a job transitions out of [`JobState::Running`].
#[derive(Debug, Clone)]
pub struct CompletionEvent {
    /// The job that finished.
    pub job_id: JobId,
    /// Final state (`Completed` or `Failed`).
    pub state: JobState,
    /// Captured stdout+stderr. Consumers MUST treat this as untrusted data.
    pub output: String,
}

/// A snapshot of a job for [`JobManager::list`].
#[derive(Debug, Clone)]
pub struct JobInfo {
    /// Job identifier.
    pub id: JobId,
    /// Current state.
    pub state: JobState,
    /// Path to the per-job log file.
    pub log_path: PathBuf,
    /// Command line the job was started with.
    pub command: String,
}

/// Sliding-window rate limiter for automatic resumes.
struct RateLimiter {
    max: usize,
    window: Duration,
    hits: Mutex<Vec<Instant>>,
}

impl RateLimiter {
    fn new(max: usize) -> Self {
        Self {
            max,
            window: Duration::from_secs(60),
            hits: Mutex::new(Vec::new()),
        }
    }

    /// Record a hit and report whether it is within the limit.
    fn allow(&self) -> bool {
        let mut hits = self.hits.lock().unwrap();
        let now = Instant::now();
        hits.retain(|t| now.duration_since(*t) < self.window);
        if hits.len() < self.max {
            hits.push(now);
            true
        } else {
            false
        }
    }

    /// Record a forced hit without consulting the limit.
    fn force(&self) {
        self.hits.lock().unwrap().push(Instant::now());
    }
}

struct JobShared {
    id: JobId,
    state: Mutex<JobState>,
    log_path: PathBuf,
    command: String,
    kill_tx: Mutex<Option<mpsc::UnboundedSender<()>>>,
}

struct Inner {
    jobs: Mutex<HashMap<JobId, Arc<JobShared>>>,
    log_dir: PathBuf,
    next_id: AtomicU64,
    completion_tx: broadcast::Sender<CompletionEvent>,
    limiter: RateLimiter,
    polling: AtomicBool,
}

/// Manages background jobs: spawning, state tracking, logs and completion.
#[derive(Clone)]
pub struct JobManager {
    inner: Arc<Inner>,
}

impl JobManager {
    /// Create a manager that writes per-job logs under `log_dir`.
    pub fn new(log_dir: impl Into<PathBuf>) -> Self {
        Self::with_options(log_dir, DEFAULT_MAX_RESUMES_PER_MINUTE)
    }

    /// Create a manager with a custom resume limit.
    pub fn with_options(log_dir: impl Into<PathBuf>, max_resumes_per_minute: usize) -> Self {
        let (completion_tx, _) = broadcast::channel(256);
        Self {
            inner: Arc::new(Inner {
                jobs: Mutex::new(HashMap::new()),
                log_dir: log_dir.into(),
                next_id: AtomicU64::new(1),
                completion_tx,
                limiter: RateLimiter::new(max_resumes_per_minute),
                polling: AtomicBool::new(true),
            }),
        }
    }

    /// Spawn `command`, returning its id immediately.
    ///
    /// A background task awaits the child and marks the job `Completed` or
    /// `Failed`, then broadcasts a [`CompletionEvent`].
    pub fn spawn(&self, command: JobCommand) -> JobId {
        let id = JobId(self.inner.next_id.fetch_add(1, Ordering::SeqCst));
        let _ = std::fs::create_dir_all(&self.inner.log_dir);
        let log_path = self.inner.log_dir.join(format!("{}.log", id.0));

        let (kill_tx, mut kill_rx) = mpsc::unbounded_channel::<()>();
        let shared = Arc::new(JobShared {
            id,
            state: Mutex::new(JobState::Running),
            log_path: log_path.clone(),
            command: command.display(),
            kill_tx: Mutex::new(Some(kill_tx)),
        });
        self.inner
            .jobs
            .lock()
            .unwrap()
            .insert(id, shared.clone());

        let mut tok = command.to_tokio_command();
        tok.kill_on_drop(true);
        match std::fs::File::create(&log_path) {
            Ok(file) => {
                let err_file = file.try_clone();
                tok.stdout(Stdio::from(file));
                match err_file {
                    Ok(f) => {
                        tok.stderr(Stdio::from(f));
                    }
                    Err(_) => {
                        tok.stderr(Stdio::null());
                    }
                }
            }
            Err(_) => {
                tok.stdout(Stdio::null());
                tok.stderr(Stdio::null());
            }
        }

        let completion_tx = self.inner.completion_tx.clone();
        let shared2 = shared.clone();
        tokio::spawn(async move {
            let mut child = match tok.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let st = JobState::Failed { exit_code: -1 };
                    *shared2.state.lock().unwrap() = st.clone();
                    let _ = completion_tx.send(CompletionEvent {
                        job_id: id,
                        state: st,
                        output: format!("failed to spawn: {e}"),
                    });
                    return;
                }
            };

            let mut killed = false;
            let status: Option<std::io::Result<std::process::ExitStatus>> = loop {
                tokio::select! {
                    res = child.wait() => break Some(res),
                    _ = kill_rx.recv() => {
                        killed = true;
                        break None;
                    }
                }
            };

            let code = if killed {
                let _ = child.start_kill();
                match child.wait().await {
                    Ok(s) => s.code().unwrap_or(-1),
                    Err(_) => -1,
                }
            } else {
                match status {
                    Some(Ok(s)) => s.code().unwrap_or(-1),
                    _ => -1,
                }
            };

            let state = if code == 0 {
                JobState::Completed { exit_code: code }
            } else {
                JobState::Failed { exit_code: code }
            };
            *shared2.state.lock().unwrap() = state.clone();
            let output = tokio::fs::read_to_string(&shared2.log_path)
                .await
                .unwrap_or_default();
            let _ = completion_tx.send(CompletionEvent {
                job_id: id,
                state,
                output,
            });
        });

        id
    }

    /// Convenience wrapper around [`JobManager::spawn`] for a program + args.
    pub fn spawn_program(&self, program: impl Into<String>, args: Vec<String>) -> JobId {
        self.spawn(JobCommand::new(program, args))
    }

    /// Current state of a job, or `None` if unknown.
    pub fn state(&self, id: JobId) -> Option<JobState> {
        self.inner
            .jobs
            .lock()
            .unwrap()
            .get(&id)
            .map(|s| s.state.lock().unwrap().clone())
    }

    /// Read the captured log for a job, if it exists.
    pub async fn output(&self, id: JobId) -> Option<String> {
        let path = self
            .inner
            .jobs
            .lock()
            .unwrap()
            .get(&id)
            .map(|s| s.log_path.clone())?;
        tokio::fs::read_to_string(path).await.ok()
    }

    /// Request termination of a job. Returns `false` if already finished.
    pub fn kill(&self, id: JobId) -> bool {
        let shared = self.inner.jobs.lock().unwrap().get(&id).cloned();
        if let Some(shared) = shared {
            let tx = shared.kill_tx.lock().unwrap().take();
            if let Some(tx) = tx {
                return tx.send(()).is_ok();
            }
        }
        false
    }

    /// Pause automatic (rate-limited) resumes.
    pub fn pause_polling(&self) {
        self.inner.polling.store(false, Ordering::SeqCst);
    }

    /// Resume automatic resumes.
    pub fn resume_polling(&self) {
        self.inner.polling.store(true, Ordering::SeqCst);
    }

    /// Whether automatic resumes are currently enabled.
    pub fn is_polling(&self) -> bool {
        self.inner.polling.load(Ordering::SeqCst)
    }

    /// Attempt a rate-limited automatic resume.
    ///
    /// Returns `false` when polling is paused or the per-minute limit is hit.
    pub fn try_resume(&self, _id: JobId) -> bool {
        if !self.inner.polling.load(Ordering::SeqCst) {
            return false;
        }
        self.inner.limiter.allow()
    }

    /// Force a resume, bypassing both polling state and the rate limit.
    pub fn wake_now(&self, _id: JobId) -> bool {
        self.inner.limiter.force();
        true
    }

    /// Snapshot every known job, ordered by id.
    pub fn list(&self) -> Vec<JobInfo> {
        let jobs = self.inner.jobs.lock().unwrap();
        let mut v: Vec<JobInfo> = jobs
            .values()
            .map(|s| JobInfo {
                id: s.id,
                state: s.state.lock().unwrap().clone(),
                log_path: s.log_path.clone(),
                command: s.command.clone(),
            })
            .collect();
        v.sort_by_key(|j| j.id);
        v
    }

    /// Subscribe to completion events. Subscribe before spawning to avoid races.
    pub fn subscribe(&self) -> broadcast::Receiver<CompletionEvent> {
        self.inner.completion_tx.subscribe()
    }

    /// Poll until a job leaves `Running`, or `timeout` elapses.
    pub async fn wait_for(&self, id: JobId, timeout: Duration) -> Option<JobState> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.state(id) {
                Some(st) if !matches!(st, JobState::Running) => return Some(st),
                Some(_) => {}
                None => return None,
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        p.push(format!("kaval-jobs-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[tokio::test]
    async fn spawn_short_job_completes_with_exit_code() {
        let dir = temp_dir("complete");
        let mgr = JobManager::new(&dir);
        let id = mgr.spawn(JobCommand::shell("echo hello"));
        let state = mgr
            .wait_for(id, Duration::from_secs(10))
            .await
            .expect("job should finish");
        assert!(matches!(state, JobState::Completed { exit_code: 0 }), "state was {state:?}");
    }

    #[tokio::test]
    async fn completion_event_carries_output() {
        let dir = temp_dir("event");
        let mgr = JobManager::new(&dir);
        let mut rx = mgr.subscribe();
        let id = mgr.spawn(JobCommand::shell("echo marker-xyz"));
        let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("event timeout")
            .expect("channel closed");
        assert_eq!(ev.job_id, id);
        assert!(matches!(ev.state, JobState::Completed { exit_code: 0 }), "state was {:?}", ev.state);
        assert!(
            ev.output.contains("marker-xyz"),
            "output was {:?}",
            ev.output
        );
    }

    #[tokio::test]
    async fn non_zero_exit_is_failed() {
        let dir = temp_dir("fail");
        let mgr = JobManager::new(&dir);
        let id = mgr.spawn(JobCommand::shell("exit 3"));
        let state = mgr
            .wait_for(id, Duration::from_secs(10))
            .await
            .expect("job should finish");
        assert!(matches!(state, JobState::Failed { exit_code: 3 }), "state was {state:?}");
    }

    #[tokio::test]
    async fn rate_limiter_blocks_seventh_and_wake_bypasses() {
        let dir = temp_dir("limit");
        let mgr = JobManager::with_options(&dir, 6);
        for i in 0..6 {
            assert!(mgr.try_resume(JobId(1)), "resume {i} should be allowed");
        }
        assert!(
            !mgr.try_resume(JobId(1)),
            "7th resume within a minute must be blocked"
        );
        assert!(mgr.wake_now(JobId(1)), "wake_now must bypass the limit");
    }

    #[tokio::test]
    async fn pause_polling_blocks_resume() {
        let dir = temp_dir("pause");
        let mgr = JobManager::new(&dir);
        mgr.pause_polling();
        assert!(!mgr.try_resume(JobId(1)));
        mgr.resume_polling();
        assert!(mgr.try_resume(JobId(1)));
    }
}



#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn shell_commands_display_as_the_line() {
        assert_eq!(JobCommand::shell("sleep 4; echo hi").display(), "sleep 4; echo hi");
        assert_eq!(JobCommand::new("cargo", vec!["test".into(), "-q".into()]).display(), "cargo test -q");
    }
}
