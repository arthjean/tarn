#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

pub fn tarn_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tarn"))
}

const FAKE_TOOL_SRC: &str = r#"
fn main() {
    if let Ok(line) = std::env::var("FAKE_STDOUT") { println!("{line}"); }
    if std::env::var_os("FAKE_ECHO_ARGS").is_some() {
        for arg in std::env::args().skip(1) { println!("{arg:?}"); }
    }
    let code = std::env::var("FAKE_EXIT").ok().and_then(|c| c.parse().ok()).unwrap_or(0);
    std::process::exit(code);
}
"#;

pub const MINIMAL_WRAPPER_SRC: &str = r#"
fn main() {
    let a: Vec<_> = std::env::args_os().collect();
    let s = std::process::Command::new(&a[1]).args(&a[2..]).status().unwrap();
    std::process::exit(s.code().unwrap_or(1));
}
"#;

static TOOLS: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

pub fn compile_tool(name: &str, src: &str) -> PathBuf {
    let mut tools = TOOLS.lock().unwrap();
    if let Some((_, p)) = tools.iter().find(|(n, _)| n == name) {
        return p.clone();
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".test-tmp")
        .join(format!("tools-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join(format!("{name}.rs"));
    std::fs::write(&src_path, src).unwrap();
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let mut cmd = Command::new("rustc");
    cmd.args(["-O", "--edition=2021", "-o"])
        .arg(&exe)
        .arg(&src_path);
    if cfg!(all(windows, target_env = "msvc")) {
        cmd.args(["-C", "target-feature=+crt-static"]);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    tools.push((name.to_owned(), exe.clone()));
    exe
}

pub fn fake_tool() -> PathBuf {
    compile_tool("fake_tool", FAKE_TOOL_SRC)
}

pub struct Sandbox {
    pub dir: PathBuf,
}

const CLEARED_ENV: &[&str] = &[
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "CARGO_BUILD_BUILD_DIR",
    "RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_MAKEFLAGS",
    "CARGO_PROFILE_DEV_TRIM_PATHS",
    "XDG_DATA_HOME",
];

impl Sandbox {
    pub fn new(name: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".test-tmp")
            .join(format!("{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["home/.cargo", "localappdata", "work"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        Sandbox { dir }
    }

    pub fn home(&self) -> PathBuf {
        self.dir.join("home")
    }
    pub fn cargo_home(&self) -> PathBuf {
        self.dir.join("home/.cargo")
    }
    pub fn cargo_config(&self) -> PathBuf {
        self.cargo_home().join("config.toml")
    }
    pub fn root(&self) -> PathBuf {
        self.dir.join("root")
    }
    pub fn work(&self) -> PathBuf {
        self.dir.join("work")
    }

    pub fn write_cargo_config(&self, text: &str) {
        std::fs::write(self.cargo_config(), text).unwrap();
    }

    pub fn isolate(&self, cmd: &mut Command) {
        let real_rustup = std::env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home =
                    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap();
                PathBuf::from(home).join(".rustup")
            });
        for var in CLEARED_ENV {
            cmd.env_remove(var);
        }
        cmd.env("RUSTUP_HOME", real_rustup)
            .env("CARGO_HOME", self.cargo_home())
            .env("TARN_ROOT", self.root())
            .env("USERPROFILE", self.home())
            .env("HOME", self.home())
            .env("LOCALAPPDATA", self.dir.join("localappdata"))
            .current_dir(self.work());
    }

    pub fn tarn(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(tarn_exe());
        self.isolate(&mut cmd);
        cmd.args(args);
        cmd
    }

    pub fn run(&self, args: &[&str]) -> Run {
        Run::from(self.tarn(args).output().unwrap())
    }

    pub fn fake_cargo_dir(&self, version: &str) -> PathBuf {
        let dir = self.dir.join(format!("fake-cargo-{version}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(
            fake_tool(),
            dir.join(format!("cargo{}", std::env::consts::EXE_SUFFIX)),
        )
        .unwrap();
        dir
    }

    pub fn run_with_cargo(&self, version: &str, args: &[&str]) -> Run {
        let dir = self.fake_cargo_dir(version);
        let mut cmd = self.tarn(args);
        cmd.env("PATH", dir)
            .env("FAKE_STDOUT", format!("cargo {version} (fake 2026-12-01)"));
        Run::from(cmd.output().unwrap())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl From<Output> for Run {
    fn from(o: Output) -> Self {
        Run {
            code: o.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }
}

impl Run {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}\nstderr: {}", self.stdout, self.stderr))
    }

    pub fn lines(&self) -> Vec<&str> {
        self.stdout.lines().collect()
    }

    pub fn next(&self) -> Option<String> {
        self.lines()
            .last()
            .and_then(|l| l.strip_prefix("next: "))
            .map(str::to_owned)
    }
}

pub fn split_command(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = cmd.chars().peekable();
    let mut has = false;
    while let Some(c) = chars.next() {
        match c {
            '\'' if quoted && chars.peek() == Some(&'\'') => {
                chars.next();
                cur.push('\'');
            }
            '\'' => {
                quoted = !quoted;
                has = true;
            }
            ' ' if !quoted => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn fake_rustc(sb: &Sandbox) -> PathBuf {
    let dir = sb.dir.join("fake-rustc");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("rustc{}", std::env::consts::EXE_SUFFIX));
    if !path.exists() {
        std::fs::copy(fake_tool(), &path).unwrap();
    }
    path
}

pub const BUILD_DIR_ID: &str = "ab/cdef0123456789";

impl Sandbox {
    pub fn build_dir(&self, id: &str) -> PathBuf {
        id.split('/')
            .fold(self.root().join("build"), |p, part| p.join(part))
    }

    pub fn unit(&self, id: &str, unit: &str) -> PathBuf {
        let dir = unit
            .split('/')
            .fold(self.build_dir(id), |p, part| p.join(part));
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::create_dir_all(dir.join("fingerprint")).unwrap();
        dir
    }

    pub fn workspace(&self, name: &str) -> PathBuf {
        let ws = self.work().join(name);
        std::fs::create_dir_all(ws.join("app/src")).unwrap();
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::write(ws.join("Cargo.lock"), "version = 4\n").unwrap();
        ws
    }

    pub fn compile(&self, manifest_dir: Option<&Path>, args: &[String]) -> Run {
        let mut cmd = Command::new(tarn_exe());
        self.isolate(&mut cmd);
        cmd.arg(fake_rustc(self)).args(args);
        cmd.env_remove("CARGO_MANIFEST_DIR");
        if let Some(m) = manifest_dir {
            cmd.env("CARGO_MANIFEST_DIR", m);
        }
        Run::from(cmd.output().unwrap())
    }
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

pub fn unix_of_rfc3339(text: &str) -> i64 {
    let (date, clock) = text.trim_end_matches('Z').split_once('T').unwrap();
    let d: Vec<i64> = date.split('-').map(|p| p.parse().unwrap()).collect();
    let c: Vec<i64> = clock.split(':').map(|p| p.parse().unwrap()).collect();
    let (y, m) = if d[1] <= 2 {
        (d[0] - 1, d[1] + 9)
    } else {
        (d[0], d[1] - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d[2] - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + c[0] * 3600 + c[1] * 60 + c[2]
}
