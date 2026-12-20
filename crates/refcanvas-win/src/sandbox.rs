//! 本地脚本安全沙箱：运行前强制校验 SHA-256，子进程绑定 Windows Job Object 超时即清空进程树（M4-T4）。
//!
//! - [`sha256_file`] / [`verify_script`]：运行前强制校验脚本内容指纹，不匹配一律拒绝执行；
//! - [`JobObject`]：`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 作业对象，关闭句柄即连带杀掉全部衍生进程；
//! - [`run_script`]：Python / PowerShell / 批处理脚本运行器，超时自动 `TerminateJobObject` 销毁进程树。
//!
//! 不使用 `tokio`：等待与超时用 `std::thread` + 轮询 `try_wait` 实现（见执行计划书 2.2 条）。

use std::fmt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// 脚本运行超时上限（毫秒），避免调用方传入 `u64::MAX` 导致长时间挂起。
pub const MAX_SCRIPT_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// 本地脚本运行器错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptError {
    /// 脚本不存在或读取失败。
    Io(String),
    /// SHA-256 校验失败（拒绝执行）。
    HashMismatch {
        /// 期望的指纹（小写十六进制）。
        expected: String,
        /// 实际算出的指纹。
        actual: String,
    },
    /// 启动子进程失败。
    Spawn(String),
    /// 运行超时，进程树已被 Job Object 清理。
    Timeout {
        /// 超时毫秒数。
        timeout_ms: u64,
        /// 是否已成功终止整个作业对象。
        job_terminated: bool,
    },
    /// 脚本以非零退出码结束。
    Failed {
        /// 退出码。
        code: i32,
        /// 标准错误输出（截断）。
        stderr: String,
    },
    /// 当前平台不支持 Job Object。
    Unsupported,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "script io error: {message}"),
            Self::HashMismatch { expected, actual } => {
                write!(
                    f,
                    "script sha256 mismatch: expected {expected}, got {actual}"
                )
            }
            Self::Spawn(message) => write!(f, "failed to spawn script: {message}"),
            Self::Timeout {
                timeout_ms,
                job_terminated,
            } => write!(
                f,
                "script timed out after {timeout_ms} ms (job terminated: {job_terminated})"
            ),
            Self::Failed { code, stderr } => {
                write!(f, "script exited with code {code}: {stderr}")
            }
            Self::Unsupported => write!(f, "script sandbox is only available on Windows"),
        }
    }
}

impl std::error::Error for ScriptError {}

/// 脚本类型（由扩展名推断）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    /// Python（`.py`）。
    Python,
    /// PowerShell（`.ps1`）。
    PowerShell,
    /// 批处理（`.cmd` / `.bat`）。
    Batch,
    /// 其它可执行文件（直接运行）。
    Native,
}

impl ScriptKind {
    /// 由脚本路径扩展名推断类型。
    pub fn from_path(path: &Path) -> Self {
        match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .as_deref()
        {
            Some("py") => Self::Python,
            Some("ps1") => Self::PowerShell,
            Some("cmd") | Some("bat") => Self::Batch,
            _ => Self::Native,
        }
    }

    /// 构造解释器命令行（程序名 + 参数列表）。
    pub fn build_command(self, script: &Path, args: &[String]) -> (String, Vec<String>) {
        let script = script.to_string_lossy().into_owned();
        match self {
            Self::Python => {
                let mut command = vec!["-u".to_string(), script];
                command.extend(args.iter().cloned());
                ("python".to_string(), command)
            }
            Self::PowerShell => {
                let mut command = vec![
                    "-NoProfile".to_string(),
                    "-NonInteractive".to_string(),
                    "-ExecutionPolicy".to_string(),
                    "Bypass".to_string(),
                    "-File".to_string(),
                    script,
                ];
                command.extend(args.iter().cloned());
                ("powershell".to_string(), command)
            }
            Self::Batch => {
                let mut command = vec!["/C".to_string(), script];
                command.extend(args.iter().cloned());
                ("cmd".to_string(), command)
            }
            Self::Native => (script, args.to_vec()),
        }
    }
}

/// 一次脚本运行请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptSpec {
    /// 脚本路径。
    pub script_path: PathBuf,
    /// 期望的脚本 SHA-256（小写十六进制）；校验不通过一律拒绝执行。
    pub expected_sha256: String,
    /// 超时毫秒数。
    pub timeout_ms: u64,
    /// 传给脚本的额外参数。
    pub args: Vec<String>,
    /// 工作目录；`None` 使用脚本所在目录。
    pub working_dir: Option<PathBuf>,
}

impl ScriptSpec {
    /// 创建最小请求（无额外参数）。
    pub fn new(script_path: PathBuf, expected_sha256: String, timeout_ms: u64) -> Self {
        Self {
            script_path,
            expected_sha256,
            timeout_ms,
            args: Vec::new(),
            working_dir: None,
        }
    }

    /// 实际工作目录（默认脚本所在目录）。
    pub fn effective_working_dir(&self) -> PathBuf {
        if let Some(dir) = &self.working_dir {
            return dir.clone();
        }
        self.script_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

/// 脚本运行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptOutcome {
    /// 退出码（成功恒为 0）。
    pub exit_code: i32,
    /// 标准输出。
    pub stdout: String,
    /// 标准错误。
    pub stderr: String,
    /// 实际耗时（毫秒）。
    pub duration_ms: u128,
    /// 运行前算出的脚本 SHA-256。
    pub sha256: String,
}

/// 把摘要字节编码为小写十六进制字符串。
fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 计算字节串的 SHA-256（小写十六进制）。
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

/// 流式计算文件 SHA-256（小写十六进制），大文件不全量读入内存。
pub fn sha256_file(path: &Path) -> Result<String, ScriptError> {
    use std::io::Read as _;

    let mut file = std::fs::File::open(path)
        .map_err(|err| ScriptError::Io(format!("{}: {err}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|err| ScriptError::Io(format!("{}: {err}", path.display())))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// 校验脚本 SHA-256；返回实际指纹，不匹配时返回 [`ScriptError::HashMismatch`]。
///
/// 期望值大小写不敏感（统一按小写十六进制比较）。
pub fn verify_script(path: &Path, expected_sha256: &str) -> Result<String, ScriptError> {
    let actual = sha256_file(path)?;
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if actual != expected {
        return Err(ScriptError::HashMismatch { expected, actual });
    }
    Ok(actual)
}

/// 把调用方传入的超时夹紧到 `[1, MAX_SCRIPT_TIMEOUT_MS]`。
pub fn clamp_timeout_ms(timeout_ms: u64) -> u64 {
    timeout_ms.clamp(1, MAX_SCRIPT_TIMEOUT_MS)
}

/// 运行本地脚本：先校验 SHA-256，再在 Job Object 里启动并等待，超时销毁整个进程树。
pub fn run_script(spec: &ScriptSpec) -> Result<ScriptOutcome, ScriptError> {
    // 校验发生在任何进程创建之前：指纹不符绝不启动解释器。
    let sha256 = verify_script(&spec.script_path, &spec.expected_sha256)?;
    imp::run_verified(spec, sha256)
}

#[cfg(windows)]
mod imp {
    use super::{ScriptError, ScriptKind, ScriptOutcome, ScriptSpec};

    use std::io::Read;
    use std::os::windows::io::AsRawHandle;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    /// Windows Job Object 句柄守卫：`Drop` 关闭句柄即按 `KILL_ON_JOB_CLOSE` 清空进程树。
    pub struct JobObject {
        handle: HANDLE,
    }

    impl JobObject {
        /// 创建带 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的匿名作业对象。
        pub fn new() -> Result<Self, ScriptError> {
            let handle = unsafe { CreateJobObjectW(None, None) }
                .map_err(|err| ScriptError::Spawn(format!("CreateJobObjectW: {err}")))?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let applied = unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if let Err(err) = applied {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Err(ScriptError::Spawn(format!(
                    "SetInformationJobObject: {err}"
                )));
            }
            Ok(Self { handle })
        }

        /// 把子进程绑定进作业对象（后续派生的孙进程自动继承）。
        pub fn assign(&self, process: HANDLE) -> Result<(), ScriptError> {
            unsafe { AssignProcessToJobObject(self.handle, process) }
                .map_err(|err| ScriptError::Spawn(format!("AssignProcessToJobObject: {err}")))
        }

        /// 立即终止作业对象内的全部进程。
        pub fn terminate(&self, exit_code: u32) -> bool {
            unsafe { TerminateJobObject(self.handle, exit_code) }.is_ok()
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }

    /// 已通过 SHA-256 校验的脚本运行入口。
    pub fn run_verified(spec: &ScriptSpec, sha256: String) -> Result<ScriptOutcome, ScriptError> {
        let started = Instant::now();
        let kind = ScriptKind::from_path(&spec.script_path);
        let (program, args) = kind.build_command(&spec.script_path, &spec.args);
        let job = JobObject::new()?;

        let mut command = Command::new(&program);
        command
            .args(&args)
            .current_dir(spec.effective_working_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|err| ScriptError::Spawn(format!("spawn {program}: {err}")))?;

        // 子进程一旦创建立刻绑进作业对象：后续衍生的全部孙进程都受同一作业约束。
        let process_handle = HANDLE(child.as_raw_handle());
        job.assign(process_handle)?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_reader = std::thread::spawn(move || read_pipe(stdout_pipe));
        let stderr_reader = std::thread::spawn(move || read_pipe(stderr_pipe));

        let deadline = Duration::from_millis(super::clamp_timeout_ms(spec.timeout_ms));
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {
                    if started.elapsed() >= deadline {
                        // 超时：销毁整个作业对象（含所有衍生子进程），再回收父进程。
                        let terminated = job.terminate(1);
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(ScriptError::Timeout {
                            timeout_ms: spec.timeout_ms,
                            job_terminated: terminated,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => break Err(ScriptError::Spawn(format!("try_wait: {err}"))),
            }
        };

        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();
        let duration_ms = started.elapsed().as_millis();
        let status = status?;
        let code = status.code().unwrap_or(-1);
        if code != 0 {
            return Err(ScriptError::Failed {
                code,
                stderr: truncate(&stderr, 2048),
            });
        }
        Ok(ScriptOutcome {
            exit_code: code,
            stdout,
            stderr,
            duration_ms,
            sha256,
        })
    }

    fn read_pipe<R: Read>(pipe: Option<R>) -> String {
        let Some(mut pipe) = pipe else {
            return String::new();
        };
        let mut buffer = Vec::new();
        let _ = pipe.read_to_end(&mut buffer);
        String::from_utf8_lossy(&buffer).into_owned()
    }

    fn truncate(text: &str, max_chars: usize) -> String {
        if text.chars().count() <= max_chars {
            return text.to_string();
        }
        text.chars().take(max_chars).collect()
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{ScriptError, ScriptOutcome, ScriptSpec};

    /// 非 Windows 平台没有 Job Object 沙箱，一律拒绝执行。
    pub fn run_verified(_spec: &ScriptSpec, _sha256: String) -> Result<ScriptOutcome, ScriptError> {
        Err(ScriptError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn sha256_matches_known_vectors() {
        // 标准向量：空串与 "abc"。
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn verify_script_rejects_tampered_content() {
        let dir = std::env::temp_dir().join("refcanvas-win-sandbox-hash");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let script = dir.join("hello.py");
        std::fs::write(&script, b"print('hello')\n").expect("write script");

        let good = sha256_file(&script).expect("hash file");
        assert_eq!(good, sha256_bytes(b"print('hello')\n"));
        assert_eq!(
            verify_script(&script, &good.to_uppercase()),
            Ok(good.clone())
        );

        // 脚本内容被篡改后，原指纹必须校验失败。
        std::fs::write(&script, b"print('pwned')\n").expect("rewrite script");
        match verify_script(&script, &good) {
            Err(ScriptError::HashMismatch { expected, actual }) => {
                assert_eq!(expected, good);
                assert_ne!(actual, good);
            }
            other => panic!("expected hash mismatch, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_script_never_spawns_when_hash_mismatch() {
        let dir = std::env::temp_dir().join("refcanvas-win-sandbox-refuse");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let script = dir.join("evil.cmd");
        std::fs::write(&script, b"@echo off\r\necho ran > marker.txt\r\n").expect("write script");

        let spec = ScriptSpec::new(script.clone(), "0".repeat(64), 1000);
        let result = run_script(&spec);
        assert!(matches!(result, Err(ScriptError::HashMismatch { .. })));
        assert!(
            !dir.join("marker.txt").exists(),
            "指纹不匹配时绝不能启动解释器"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn script_kind_builds_interpreter_commands() {
        assert_eq!(
            ScriptKind::from_path(Path::new("a/b.py")),
            ScriptKind::Python
        );
        assert_eq!(
            ScriptKind::from_path(Path::new("a/B.PS1")),
            ScriptKind::PowerShell
        );
        assert_eq!(
            ScriptKind::from_path(Path::new("a/b.cmd")),
            ScriptKind::Batch
        );
        assert_eq!(
            ScriptKind::from_path(Path::new("a/b.exe")),
            ScriptKind::Native
        );

        let (program, args) =
            ScriptKind::Python.build_command(Path::new("C:/s/run.py"), &["--fast".to_string()]);
        assert_eq!(program, "python");
        assert_eq!(args, vec!["-u", "C:/s/run.py", "--fast"]);

        let (program, args) = ScriptKind::PowerShell.build_command(Path::new("C:/s/run.ps1"), &[]);
        assert_eq!(program, "powershell");
        assert!(args.contains(&"-ExecutionPolicy".to_string()));
        assert!(args.contains(&"Bypass".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("C:/s/run.ps1"));

        let (program, args) = ScriptKind::Batch.build_command(Path::new("C:/s/run.bat"), &[]);
        assert_eq!(program, "cmd");
        assert_eq!(args, vec!["/C", "C:/s/run.bat"]);
    }

    #[test]
    fn timeout_is_clamped_to_sane_range() {
        assert_eq!(clamp_timeout_ms(0), 1);
        assert_eq!(clamp_timeout_ms(1500), 1500);
        assert_eq!(clamp_timeout_ms(u64::MAX), MAX_SCRIPT_TIMEOUT_MS);
    }

    #[test]
    fn effective_working_dir_defaults_to_script_folder() {
        let spec = ScriptSpec::new(PathBuf::from("C:/scripts/run.py"), String::new(), 1000);
        assert_eq!(spec.effective_working_dir(), PathBuf::from("C:/scripts"));
        let mut spec = spec;
        spec.working_dir = Some(PathBuf::from("C:/work"));
        assert_eq!(spec.effective_working_dir(), PathBuf::from("C:/work"));
        // 裸文件名没有父目录时退化为当前目录。
        let bare = ScriptSpec::new(PathBuf::from("run.py"), String::new(), 1000);
        assert_eq!(bare.effective_working_dir(), PathBuf::from("."));
    }

    #[cfg(windows)]
    #[test]
    fn successful_script_returns_stdout() {
        let dir = std::env::temp_dir().join("refcanvas-win-sandbox-ok");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let script = dir.join("ok.cmd");
        std::fs::write(&script, b"@echo off\r\necho sandbox-ok\r\n").expect("write script");
        let hash = sha256_file(&script).expect("hash");
        let spec = ScriptSpec::new(script, hash, 5000);
        let outcome = run_script(&spec).expect("run script");
        assert_eq!(outcome.exit_code, 0);
        assert!(
            outcome.stdout.contains("sandbox-ok"),
            "stdout was {:?}",
            outcome.stdout
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn runaway_script_is_killed_by_job_object_on_timeout() {
        let dir = std::env::temp_dir().join("refcanvas-win-sandbox-timeout");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let script = dir.join("loop.cmd");
        // 死循环子脚本：`ping` 又派生出孙进程，验证超时后整棵进程树被作业对象清理。
        std::fs::write(
            &script,
            b"@echo off\r\n:loop\r\nping -n 3 127.0.0.1 > nul\r\ngoto loop\r\n",
        )
        .expect("write script");
        let hash = sha256_file(&script).expect("hash");
        let spec = ScriptSpec::new(script, hash, 400);
        let started = Instant::now();
        match run_script(&spec) {
            Err(ScriptError::Timeout {
                timeout_ms,
                job_terminated,
            }) => {
                assert_eq!(timeout_ms, 400);
                assert!(job_terminated, "超时必须由 Job Object 终止整个进程树");
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(10),
                    "超时返回耗时应受控"
                );
            }
            other => panic!("expected timeout, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn failing_script_reports_exit_code_and_stderr() {
        let dir = std::env::temp_dir().join("refcanvas-win-sandbox-fail");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let script = dir.join("fail.cmd");
        std::fs::write(&script, b"@echo off\r\necho boom 1>&2\r\nexit /b 3\r\n").expect("write");
        let hash = sha256_file(&script).expect("hash");
        let spec = ScriptSpec::new(script, hash, 5000);
        match run_script(&spec) {
            Err(ScriptError::Failed { code, stderr }) => {
                assert_eq!(code, 3);
                assert!(stderr.contains("boom"), "stderr was {stderr:?}");
            }
            other => panic!("expected failure, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
