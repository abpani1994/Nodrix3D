//! `nodrix-cli`: console front end for Nodrix's command line.
//!
//! `nodrix.exe` is a Windows GUI program, so terminals don't wait for it or
//! show its output. This tiny console program runs the `nodrix.exe` next to
//! it with the same arguments, copies its output through, and returns its
//! exit code. Everything else lives in `nodrix.exe`; this file has no
//! dependencies, so it adds only a few hundred KB.
//!
//!     nodrix-cli render model.nodrix -o front.png --view front

use std::io::{Read, Write};
use std::process::{Command, ExitCode, Stdio};

fn main() -> ExitCode {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(if cfg!(windows) { "nodrix.exe" } else { "nodrix" })));
    let Some(exe) = exe.filter(|p| p.exists()) else {
        eprintln!("nodrix-cli: nodrix.exe was not found next to nodrix-cli");
        return ExitCode::from(3);
    };
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty() {
        args.push("help".into());
    }
    let child = Command::new(&exe).args(&args).stdin(Stdio::inherit()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            eprintln!("nodrix-cli: could not start {}: {e}", exe.display());
            return ExitCode::from(3);
        }
    };
    // Copy both streams as they arrive (a thread for stderr so neither pipe
    // fills up and blocks the other).
    let mut err = child.stderr.take().expect("piped stderr");
    let err_thread = std::thread::spawn(move || copy(&mut err, &mut std::io::stderr()));
    if let Some(mut out) = child.stdout.take() {
        copy(&mut out, &mut std::io::stdout());
    }
    let _ = err_thread.join();
    match child.wait() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(3).clamp(0, 255) as u8),
        Err(_) => ExitCode::from(3),
    }
}

fn copy(from: &mut impl Read, to: &mut impl Write) {
    let mut buf = [0u8; 8192];
    while let Ok(n) = from.read(&mut buf) {
        if n == 0 || to.write_all(&buf[..n]).is_err() {
            break;
        }
        let _ = to.flush();
    }
}
