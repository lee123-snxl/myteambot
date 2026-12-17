use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn normalize(value: &str) -> Result<String, String> {
    match value.trim() {
        "" | "off" => Ok(String::new()),
        "ask" => Ok("ask".into()),
        "allow" => Ok("allow".into()),
        _ => Err("终端权限无效".into()),
    }
}

pub fn label(value: &str) -> &'static str {
    match value {
        "ask" => "每次确认",
        "allow" => "直接允许",
        _ => "关闭",
    }
}

pub fn run(root: &str, command: &str) -> Result<String, String> {
    run_for(root, command, Duration::from_secs(30))
}

pub fn run_for(root: &str, command: &str, limit: Duration) -> Result<String, String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("请填写命令".into());
    }
    if command.chars().count() > 4000 {
        return Err("命令过长".into());
    }
    let mut child = command_builder(command)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("无法启动命令：{err}"))?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out_handle = thread::spawn(move || read_pipe(stdout.as_mut()));
    let err_handle = thread::spawn(move || read_pipe(stderr.as_mut()));
    let started = Instant::now();
    let status = loop {
        if started.elapsed() >= limit {
            kill_tree(&mut child);
            let output = join(out_handle.join().unwrap_or_default(), err_handle.join().unwrap_or_default());
            return Ok(format!("命令超时，已结束进程。\n{}", clip(&output)));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(30)),
            Err(err) => return Err(format!("无法启动命令：{err}")),
        }
    };
    let output = join(out_handle.join().unwrap_or_default(), err_handle.join().unwrap_or_default());
    let code = status.code().map(|code| code.to_string()).unwrap_or_else(|| "未知".into());
    Ok(format!("退出码 {code}\n{}", clip(&output)))
}

fn command_builder(script: &str) -> Command {
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

fn read_pipe(pipe: Option<&mut impl Read>) -> String {
    let Some(pipe) = pipe else {
        return String::new();
    };
    let mut bytes = Vec::new();
    let _ = pipe.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

fn join(stdout: String, stderr: String) -> String {
    match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout,
        (true, false) => stderr,
        (false, false) => format!("{stdout}{stderr}"),
    }
}

fn clip(text: &str) -> String {
    if text.chars().count() <= 100_000 {
        return text.to_string();
    }
    let body: String = text.chars().take(100_000).collect();
    format!("{body}\n（只保留前 10 万字）")
}

fn kill_tree(child: &mut std::process::Child) {
    let id = child.id().to_string();
    let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &id]).output();
    let _ = child.kill();
    let _ = child.wait();
}
