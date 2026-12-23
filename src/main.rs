//! swarmd: many agents edit one ordinary folder at once, and no edit is lost.
//!
//!   swarmd watch  <dir>                                   the daemon, as root
//!
//! For testing:
//!   swarmd seed   <dir> <files>
//!   swarmd hammer <dir> <agents> <edits each> <files> <rename|inplace|mixed|churn|edit|claude>
//!   swarmd endure <dir> <agents> <files> <minutes> <seconds between edits> [claude]
use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod alert;
mod cli;
mod doctor;
mod daemon;
mod layout;
mod lines;
mod load;
mod lz4;
mod pack;
mod project;
mod stats;
#[cfg(test)]
mod sim;

type Bytes = Arc<str>;
/// Inode, modification time (nanoseconds), size.
type Stamp = (u64, i64, u64);

fn stamp(p: &Path) -> Option<Stamp> {
    fs::metadata(p).ok().map(|m| daemon::stamp_of(&m))
}

fn env_ms(k: &str, d: u64) -> Duration {
    Duration::from_millis(std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d))
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let n = |s: &str| s.parse::<usize>().unwrap_or_else(|_| panic!("not a number: {s}"));
    match a[..] {
        ["watch", dir] => {
            unsafe { libc::signal(libc::SIGIO, libc::SIG_IGN) };
            daemon::run(Path::new(dir))
        }
        ["seed", dir, files] => load::seed(Path::new(dir), n(files)),
        ["seed-scale", dir, agents, files] => load::seed_scale(Path::new(dir), n(agents), n(files)),
        ["hammer", dir, agents, calls, files, style] => load::hammer(Path::new(dir), n(agents), n(calls), n(files), style),
        ["agent", dir, a, calls, hot, style] => {
            let (mine, removed) = load::agent(Path::new(dir), n(a), n(calls), n(hot), style);
            mine.iter().for_each(|(i, t)| println!("{i} {t}"));
            removed.iter().for_each(|t| println!("- {t}"));
        }
        ["endure", dir, agents, files, minutes, pause] => load::endure(Path::new(dir), n(agents), n(files), n(minutes), n(pause), None),
        ["endure", dir, agents, files, minutes, pause, style] => load::endure(Path::new(dir), n(agents), n(files), n(minutes), n(pause), Some(style)),
        ["scale", dir, agents, files, secs, cadence] => {
            let c: f64 = cadence.parse().unwrap_or_else(|_| panic!("not a number: {cadence}"));
            load::scale(Path::new(dir), n(agents), n(files), n(secs), c)
        }
        ["idle-cost", dir, agents, files, secs] => load::idle_cost(Path::new(dir), n(agents), n(files), n(secs)),
        ["scale-tool", file, slot, prefix, line, style, think_ms] => {
            let ok = load::scale_tool(Path::new(file), n(slot), prefix, line, style, Duration::from_millis(n(think_ms) as u64));
            std::process::exit(!ok as i32)
        }
        ["again", file, how] => load::again(Path::new(file), how),
        ["step", file, agent, func, expect, next, how] => {
            let expect = (expect != "any").then(|| expect.parse::<u64>().unwrap_or_else(|_| panic!("not a number: {expect}")));
            let next = next.parse::<u64>().unwrap_or_else(|_| panic!("not a number: {next}"));
            std::process::exit(load::step(Path::new(file), n(agent), n(func), expect, next, how))
        }
        ["one", dir, i, func, tag, style, gap] => {
            let ok = load::one(Path::new(dir), n(i), n(func), tag, style, Duration::from_millis(n(gap) as u64));
            std::process::exit(!ok as i32)
        }
        _ => if let Err(e) = cli::run(&a) {
            if e.kind() != std::io::ErrorKind::BrokenPipe {
                eprintln!("swarmd: {e}");
                std::process::exit(if e.kind() == std::io::ErrorKind::InvalidInput { 2 } else { 1 });
            }
        }
    }
}
