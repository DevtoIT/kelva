use std::env;
use std::io::{self, IsTerminal, Write as _};
use std::net::SocketAddr;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_FAILURE_LOG_LINES: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputMode {
    Default,
    Quiet,
    Verbose,
}

#[derive(Debug)]
pub(crate) struct DevOutput {
    mode: OutputMode,
    stdout_tty: bool,
    use_color_stdout: bool,
    use_color_stderr: bool,
    tz_offset_secs: i64,
    lock: Mutex<()>,
}

impl DevOutput {
    pub(crate) fn new(quiet: bool, verbose: bool) -> Self {
        let mode = if quiet {
            OutputMode::Quiet
        } else if verbose {
            OutputMode::Verbose
        } else {
            OutputMode::Default
        };
        let stdout_tty = io::stdout().is_terminal();
        let stderr_tty = io::stderr().is_terminal();
        let no_color = env::var_os("NO_COLOR").is_some();
        Self {
            mode,
            stdout_tty,
            use_color_stdout: stdout_tty && !no_color,
            use_color_stderr: stderr_tty && !no_color,
            tz_offset_secs: detect_local_tz_offset_secs(),
            lock: Mutex::new(()),
        }
    }

    pub(crate) fn is_quiet(&self) -> bool {
        self.mode == OutputMode::Quiet
    }

    pub(crate) fn is_verbose(&self) -> bool {
        self.mode == OutputMode::Verbose
    }

    pub(crate) fn header(&self) {
        if self.mode != OutputMode::Default {
            return;
        }
        let _guard = self.lock.lock();
        let version = env!("CARGO_PKG_VERSION");
        let mut out = io::stdout().lock();
        if self.use_color_stdout {
            let _ = writeln!(
                out,
                "\n\x1b[1;36mkelvac dev\x1b[0m  \x1b[2mv{version}\x1b[0m\n"
            );
        } else {
            let _ = writeln!(out, "\nkelvac dev  v{version}\n");
        }
        let _ = out.flush();
    }

    pub(crate) fn step_pending(&self, label: &str, detail: &str) {
        if self.mode != OutputMode::Default || !self.stdout_tty {
            return;
        }
        let _guard = self.lock.lock();
        let mut out = io::stdout().lock();
        if self.use_color_stdout {
            let _ = write!(
                out,
                "  \x1b[2m[..]\x1b[0m {label:<10} \x1b[2m{detail}\x1b[0m"
            );
        } else {
            let _ = write!(out, "  [..] {label:<10} {detail}");
        }
        let _ = out.flush();
    }

    pub(crate) fn step_done(&self, label: &str, detail: &str, elapsed: Duration) {
        if self.mode != OutputMode::Default {
            return;
        }
        let dur = format_duration(elapsed);
        let _guard = self.lock.lock();
        let mut out = io::stdout().lock();
        let prefix = if self.stdout_tty { "\r\x1b[2K" } else { "" };
        if self.use_color_stdout {
            let _ = writeln!(
                out,
                "{prefix}  \x1b[32m[ok]\x1b[0m {label:<10} {detail} \x1b[2m({dur})\x1b[0m"
            );
        } else {
            let _ = writeln!(out, "{prefix}  [ok] {label:<10} {detail} ({dur})");
        }
        let _ = out.flush();
    }

    pub(crate) fn step_fail(&self, label: &str, detail: &str) {
        if self.is_verbose() {
            return;
        }
        let _guard = self.lock.lock();
        let mut out = io::stdout().lock();
        let prefix = if self.stdout_tty { "\r\x1b[2K" } else { "" };
        if self.use_color_stdout {
            let _ = writeln!(out, "{prefix}  \x1b[31m[!!]\x1b[0m {label:<10} {detail}");
        } else {
            let _ = writeln!(out, "{prefix}  [!!] {label:<10} {detail}");
        }
        let _ = out.flush();
    }

    pub(crate) fn local_url(&self, addr: SocketAddr) {
        if self.mode != OutputMode::Default {
            return;
        }
        let _guard = self.lock.lock();
        let mut out = io::stdout().lock();
        if self.use_color_stdout {
            let _ = writeln!(
                out,
                "\n  \x1b[1mLocal:\x1b[0m \x1b[36mhttp://{addr}\x1b[0m\n"
            );
        } else {
            let _ = writeln!(out, "\n  Local: http://{addr}\n");
        }
        let _ = out.flush();
    }

    pub(crate) fn kelvac_event(&self, kind: &str, detail: &str, elapsed: Option<Duration>) {
        if self.mode != OutputMode::Default {
            return;
        }
        let ts = self.timestamp();
        let _guard = self.lock.lock();
        let mut out = io::stdout().lock();
        let dur_suffix = elapsed.map(|d| format!(" ({})", format_duration(d)));
        let dur_str = dur_suffix.as_deref().unwrap_or("");
        if self.use_color_stdout {
            let kind_color = match kind {
                "markup" | "css" | "ready" => "\x1b[32m",
                "schema" | "backend" => "\x1b[33m",
                _ => "\x1b[36m",
            };
            if detail.is_empty() {
                let _ = writeln!(
                    out,
                    "\x1b[2m{ts}\x1b[0m  \x1b[36mkelvac\x1b[0m \x1b[2m|\x1b[0m {kind_color}{kind}\x1b[0m\x1b[2m{dur_str}\x1b[0m"
                );
            } else {
                let _ = writeln!(
                    out,
                    "\x1b[2m{ts}\x1b[0m  \x1b[36mkelvac\x1b[0m \x1b[2m|\x1b[0m {kind_color}{kind:<8}\x1b[0m {detail}\x1b[2m{dur_str}\x1b[0m"
                );
            }
        } else if detail.is_empty() {
            let _ = writeln!(out, "{ts}  kelvac | {kind}{dur_str}");
        } else {
            let _ = writeln!(out, "{ts}  kelvac | {kind:<8} {detail}{dur_str}");
        }
        let _ = out.flush();
    }

    pub(crate) fn kelvac_warn(&self, msg: &str) {
        if self.is_quiet() {
            return;
        }
        if self.is_verbose() {
            let _guard = self.lock.lock();
            eprintln!("warning: {msg}");
            return;
        }
        let ts = self.timestamp();
        let _guard = self.lock.lock();
        let mut err = io::stderr().lock();
        if self.use_color_stderr {
            let _ = writeln!(
                err,
                "\x1b[2m{ts}\x1b[0m  \x1b[36mkelvac\x1b[0m \x1b[2m|\x1b[0m \x1b[33mwarn    \x1b[0m {msg}"
            );
        } else {
            let _ = writeln!(err, "{ts}  kelvac | warn     {msg}");
        }
        let _ = err.flush();
    }

    pub(crate) fn kelvac_error(&self, msg: &str) {
        if self.is_verbose() {
            let _guard = self.lock.lock();
            eprintln!("error: {msg}");
            return;
        }
        let ts = self.timestamp();
        let _guard = self.lock.lock();
        let mut err = io::stderr().lock();
        if self.use_color_stderr {
            let _ = writeln!(
                err,
                "\x1b[2m{ts}\x1b[0m  \x1b[36mkelvac\x1b[0m \x1b[2m|\x1b[0m \x1b[31merror   \x1b[0m {msg}"
            );
        } else {
            let _ = writeln!(err, "{ts}  kelvac | error    {msg}");
        }
        let _ = err.flush();
    }

    pub(crate) fn server_line(&self, line: &str, is_stderr: bool) {
        if self.mode != OutputMode::Default {
            return;
        }
        let ts = self.timestamp();
        let _guard = self.lock.lock();
        if is_stderr {
            let mut err = io::stderr().lock();
            if self.use_color_stderr {
                let _ = writeln!(
                    err,
                    "\x1b[2m{ts}\x1b[0m  \x1b[35mserver\x1b[0m \x1b[2m|\x1b[0m {line}"
                );
            } else {
                let _ = writeln!(err, "{ts}  server | {line}");
            }
            let _ = err.flush();
        } else {
            let mut out = io::stdout().lock();
            if self.use_color_stdout {
                let _ = writeln!(
                    out,
                    "\x1b[2m{ts}\x1b[0m  \x1b[35mserver\x1b[0m \x1b[2m|\x1b[0m {line}"
                );
            } else {
                let _ = writeln!(out, "{ts}  server | {line}");
            }
            let _ = out.flush();
        }
    }

    pub(crate) fn child_failure_logs(&self, label: &str, lines: &[String]) {
        if self.is_verbose() || lines.is_empty() {
            return;
        }
        let start = lines.len().saturating_sub(MAX_FAILURE_LOG_LINES);
        let tail = &lines[start..];
        let _guard = self.lock.lock();
        let mut err = io::stderr().lock();
        if self.use_color_stderr {
            let _ = writeln!(err, "\x1b[2m--- {label} output ---\x1b[0m");
            for line in tail {
                let _ = writeln!(err, "  {line}");
            }
            let _ = writeln!(err, "\x1b[2m--- end {label} output ---\x1b[0m");
        } else {
            let _ = writeln!(err, "--- {label} output ---");
            for line in tail {
                let _ = writeln!(err, "  {line}");
            }
            let _ = writeln!(err, "--- end {label} output ---");
        }
        let _ = err.flush();
    }

    fn timestamp(&self) -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let local = (secs + self.tz_offset_secs).rem_euclid(86_400);
        let hours = local / 3600;
        let minutes = (local % 3600) / 60;
        let seconds = local % 60;
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    }
}

pub(crate) fn format_duration(duration: Duration) -> String {
    let ms = duration.as_millis();
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", duration.as_secs_f64())
    }
}

fn detect_local_tz_offset_secs() -> i64 {
    let Ok(output) = Command::new("date").arg("+%z").output() else {
        return 0;
    };
    if !output.status.success() {
        return 0;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_tz_offset(text.trim()).unwrap_or(0)
}

fn parse_tz_offset(raw: &str) -> Option<i64> {
    let bytes = raw.as_bytes();
    if bytes.len() != 5 {
        return None;
    }
    let sign = match bytes[0] {
        b'+' => 1_i64,
        b'-' => -1_i64,
        _ => return None,
    };
    let hours: i64 = raw.get(1..3)?.parse().ok()?;
    let mins: i64 = raw.get(3..5)?.parse().ok()?;
    Some(sign * (hours * 3600 + mins * 60))
}
