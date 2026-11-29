//! The launcher: what `victory.exe` shows when it is started without
//! arguments (from Explorer, next to the game). It chooses what a run gets
//! ([`choices`]), translates shaders and warms pipelines, and starts the game;
//! each of these is this same executable with the arguments
//! `scripts/play.ps1` gives it.

mod choices;
mod window;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use choices::Choices;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetExitCodeProcess, INFINITE,
    PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};

const TITLE: &str = "game_scarlett_master.exe";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Shaders,
    Warm,
    WarmAll,
    Play,
}

impl Job {
    fn name(self) -> &'static str {
        match self {
            Job::Shaders => "Translating shaders",
            Job::Warm => "Warming the pipelines you have used",
            Job::WarmAll => "Warming every known pipeline",
            Job::Play => "The game",
        }
    }

    fn arguments(self) -> &'static [&'static str] {
        match self {
            Job::Shaders => &["shaders"],
            Job::Warm => &["warm", "--used"],
            Job::WarmAll => &["warm"],
            Job::Play => &["run"],
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The folder settings and logs are kept in.
fn home() -> Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").context("no LOCALAPPDATA")?;
    Ok(PathBuf::from(local).join("revictory"))
}

/// The folder this executable is in.
fn here() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

fn read(name: &str) -> String {
    home().ok().and_then(|h| std::fs::read_to_string(h.join(name)).ok()).unwrap_or_default()
}

/// AMD's DLLs (MIT licence, as in `bin/fidelityfx-2.4.0`), so that the
/// executable alone is enough.
const FIDELITYFX: [(&str, &[u8]); 4] = [
    ("LICENSE.txt", include_bytes!("../../../bin/fidelityfx-2.4.0/LICENSE.txt")),
    (
        "amd_fidelityfx_loader_dx12.dll",
        include_bytes!("../../../bin/fidelityfx-2.4.0/amd_fidelityfx_loader_dx12.dll"),
    ),
    (
        "amd_fidelityfx_upscaler_dx12.dll",
        include_bytes!("../../../bin/fidelityfx-2.4.0/amd_fidelityfx_upscaler_dx12.dll"),
    ),
    (
        "amd_fidelityfx_framegeneration_dx12.dll",
        include_bytes!("../../../bin/fidelityfx-2.4.0/amd_fidelityfx_framegeneration_dx12.dll"),
    ),
];

/// The folder of AMD's DLLs: one named in the environment, a `fidelityfx`
/// folder next to us, or our own copies, written out where they are not yet.
fn fidelityfx(home: &Path) -> Result<PathBuf> {
    if let Some(named) = std::env::var_os("VICTORY_FIDELITYFX_DIR").filter(|v| !v.is_empty()) {
        return Ok(named.into());
    }
    let beside = here().join("fidelityfx");
    if beside.join(FIDELITYFX[2].0).is_file() {
        return Ok(beside);
    }
    let own = home.join("fidelityfx-2.4.0");
    std::fs::create_dir_all(&own)?;
    for (name, bytes) in FIDELITYFX {
        let path = own.join(name);
        if std::fs::read(&path).is_ok_and(|there| there == bytes) {
            continue;
        }
        let fresh = own.join(format!("{name}.new"));
        std::fs::write(&fresh, bytes).with_context(|| format!("writing {}", fresh.display()))?;
        std::fs::rename(&fresh, &path).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(own)
}

/// Whether a `victory.toml` in `dir` names the FidelityFX folder (it is left
/// to it then).
fn toml_names_fidelityfx(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("victory.toml"))
        .is_ok_and(|text| text.lines().any(|l| l.trim_start().starts_with("fidelityfx_dir")))
}

/// Environment for a child job: inherits non-`VICTORY_*` variables plus path
/// variables, then applies the chosen launch settings.
fn job_env(job: Job, c: &Choices, dir: &Path, home: &Path, here: &Path, stamp: u64) -> Result<BTreeMap<String, (String, String)>> {
    const PATHS: [&str; 4] = ["VICTORY_CONFIG", "VICTORY_CACHE_DIR", "VICTORY_DATA_DIR", "VICTORY_FIDELITYFX_DIR"];
    let mut env = BTreeMap::new();
    for (k, v) in std::env::vars_os() {
        let name = k.to_string_lossy().into_owned();
        let upper = name.to_uppercase();
        if upper.starts_with("VICTORY_") && !PATHS.contains(&upper.as_str()) {
            continue;
        }
        env.insert(upper, (name, v.to_string_lossy().into_owned()));
    }
    let mut put = |k: &str, v: String| {
        env.insert(k.to_uppercase(), (k.to_owned(), v));
    };
    put("VICTORY_GAME_DIR", dir.to_string_lossy().into_owned());
    for (k, v) in c.settings(cfg!(feature = "diagnostics")) {
        put(&k, v);
    }
    if !toml_names_fidelityfx(here) {
        put("VICTORY_FIDELITYFX_DIR", fidelityfx(home)?.to_string_lossy().into_owned());
    }
    if c.log && job == Job::Play {
        put("VICTORY_LOG_FILE", home.join("logs").join(format!("play-{stamp}.log")).to_string_lossy().into_owned());
    }
    Ok(env)
}

/// Quotes one Windows command-line argument per `CommandLineToArgvW` rules.
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"')) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                for _ in 0..(slashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                slashes = 0;
            }
            _ => {
                for _ in 0..slashes {
                    out.push('\\');
                }
                slashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(slashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Builds a sorted UTF-16 `KEY=VALUE\0...\0\0` block for `CreateProcessW`
/// with `CREATE_UNICODE_ENVIRONMENT`.
fn env_block(env: &BTreeMap<String, (String, String)>) -> Vec<u16> {
    let mut out = Vec::new();
    for (k, v) in env.values() {
        out.extend(k.encode_utf16());
        out.push(b'=' as u16);
        out.extend(v.encode_utf16());
        out.push(0);
    }
    if out.is_empty() {
        out.push(0);
    }
    out.push(0);
    out
}

/// Spawns `exe` with `args` in a brand-new visible console window without
/// inheriting the parent's (possibly detached or ConPTY) standard handles,
/// which avoids `ERROR_NOT_SUPPORTED (os error 50)` from `CreateProcessW`.
fn run_in_new_console(
    exe: &Path,
    args: &[&str],
    env: &BTreeMap<String, (String, String)>,
    cwd: &Path,
) -> std::io::Result<u32> {
    let exe_str = exe.to_string_lossy();
    let app = wide(&exe_str);
    let mut cmdline_str = quote_arg(&exe_str);
    for arg in args {
        cmdline_str.push(' ');
        cmdline_str.push_str(&quote_arg(arg));
    }
    let mut cmdline = wide(&cmdline_str);
    let mut env_buf = env_block(env);
    let cwd_buf = (!cwd.as_os_str().is_empty()).then(|| wide(&cwd.to_string_lossy()));
    let cwd_ptr = cwd_buf.as_ref().map_or(null(), |v| v.as_ptr());

    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: valid NUL-terminated UTF-16 buffers, `bInheritHandles = 0`, and
    // `dwFlags = 0` so Windows gives the child fresh console stdio handles.
    let ok = unsafe {
        CreateProcessW(
            app.as_ptr(),
            cmdline.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            env_buf.as_mut_ptr().cast(),
            cwd_ptr,
            &startup,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: valid process and thread handles returned by `CreateProcessW`.
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = u32::MAX;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
        Ok(code)
    }
}

/// This executable, to do `Job::Play` with what is chosen.
fn play_command(c: &Choices, game: &Path, env: &BTreeMap<String, (String, String)>, here: &Path) -> Result<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(Job::Play.arguments()).arg(game).arg("--execute");
    if c.series_s {
        cmd.args(["--console", "series-s"]);
    }
    cmd.env_clear();
    for (k, v) in env.values() {
        cmd.env(k, v);
    }
    if !here.as_os_str().is_empty() {
        cmd.current_dir(here);
    }
    Ok(cmd)
}

/// Does `jobs` one after the other, up to the first that fails.
fn start(window: HWND, jobs: Vec<Job>, c: Choices) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let target = window as usize;
    std::thread::spawn(move || {
        let (mut code, mut last) = (0u32, Job::Play);
        for job in jobs {
            last = job;
            window::status(target as HWND, &format!("{} ...", job.name()));
            match one(job, &c, target as HWND) {
                Ok(0) => {}
                Ok(failed) => {
                    code = failed;
                    break;
                }
                Err(e) => {
                    code = u32::MAX;
                    window::say(target as HWND, &format!("{e:#}"));
                    break;
                }
            }
        }
        BUSY.store(false, Ordering::Release);
        window::done(target as HWND, code, last);
    });
}

fn one(job: Job, c: &Choices, window: HWND) -> Result<u32> {
    use std::os::windows::process::CommandExt;
    let game = Path::new(&c.exe);
    let dir = game.parent().filter(|p| p.is_dir()).context("The game's executable was not found.")?;
    let home = home()?;
    std::fs::create_dir_all(home.join("logs"))?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let here = here();
    let env = job_env(job, c, dir, &home, &here, stamp)?;
    if job == Job::Play {
        let mut cmd = play_command(c, game, &env, &here)?;
        let out = std::fs::File::create(home.join("logs").join("launcher-output.txt"))?;
        cmd.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out).creation_flags(CREATE_NO_WINDOW);
        let mut child = cmd.spawn().with_context(|| format!("{} could not be started", job.name()))?;
        window::hide(window);
        Ok(child.wait()?.code().unwrap_or(-1) as u32)
    } else {
        let exe = std::env::current_exe()?;
        run_in_new_console(&exe, job.arguments(), &env, &here)
            .with_context(|| format!("{} could not be started", job.name()))
    }
}

/// Keeps what the window shows. (What the game's menu saved meanwhile is read
/// again when a run is over, before the window can be used.)
fn keep(c: &Choices) -> Result<()> {
    let home = home()?;
    std::fs::create_dir_all(&home)?;
    std::fs::write(home.join("launcher.txt"), c.own())?;
    std::fs::write(home.join("overlay.txt"), c.menu(&read("overlay.txt")))?;
    Ok(())
}

/// What was kept; the game next to us where none was chosen or it is gone.
fn kept() -> Choices {
    let mut c = Choices::read(&read("launcher.txt"), &read("overlay.txt"));
    let beside = here().join(TITLE);
    if beside.is_file() {
        c.exe = beside.to_string_lossy().into_owned();
    } else if !Path::new(&c.exe).is_file() {
        c.exe = String::new();
    }
    c
}

/// Shows the launcher until it is closed.
pub(crate) fn run() -> Result<()> {
    window::run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_windows_arguments_and_builds_env_block() {
        assert_eq!(quote_arg("warm"), "warm");
        assert_eq!(quote_arg("--used"), "--used");
        assert_eq!(quote_arg(r"C:\My Games\victory.exe"), r#""C:\My Games\victory.exe""#);
        assert_eq!(quote_arg(r#"a "b" c\"#), r#""a \"b\" c\\""#);

        let mut env = BTreeMap::new();
        env.insert("B".into(), ("B".into(), "2".into()));
        env.insert("A".into(), ("a".into(), "1".into()));
        let block = env_block(&env);
        let decoded = String::from_utf16(&block).unwrap();
        assert_eq!(decoded, "a=1\0B=2\0\0");
    }

    #[test]
    fn spawns_child_in_new_console_without_os_error_50() {
        let mut env = BTreeMap::new();
        for (k, v) in std::env::vars_os() {
            let name = k.to_string_lossy().into_owned();
            env.insert(name.to_uppercase(), (name, v.to_string_lossy().into_owned()));
        }
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let code = run_in_new_console(Path::new(&comspec), &["/c", "exit", "0"], &env, Path::new(""))
            .expect("CreateProcessW with CREATE_NEW_CONSOLE should not fail with os error 50");
        assert_eq!(code, 0);
    }
}
