use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde_json::Value;
use tracing::{info, warn};

use crate::banner::Banner;

const ENV_FILE: &str = "/etc/game-mode/approval.env";
const DEFAULT_SOCKET: &str = "/run/access-gate/ctrl.sock";

struct Cfg {
    socket: String,
    timeout_secs: u64,
    disabled: bool,
}

fn load_cfg() -> Cfg {
    let mut file_vars: HashMap<String, String> = HashMap::new();
    if let Ok(text) = fs::read_to_string(ENV_FILE) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                file_vars.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    let get = |key: &str| {
        std::env::var(key)
            .ok()
            .or_else(|| file_vars.get(key).cloned())
    };
    Cfg {
        socket: get("AG_CTRL_SOCKET").unwrap_or_else(|| DEFAULT_SOCKET.into()),
        timeout_secs: get("AG_TIMEOUT").and_then(|v| v.parse().ok()).unwrap_or(90),
        disabled: get("AG_DISABLED")
            .map(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false),
    }
}

fn read_json_line(reader: &mut BufReader<UnixStream>) -> Option<Value> {
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    serde_json::from_str(line.trim()).ok()
}

pub struct Prompt<'a> {
    pub title: &'a str,
    pub path: &'a str,
    pub retry_hint: &'a str,
}

pub const GUIDE_PROMPT: Prompt<'static> = Prompt {
    title: "Enter game mode?",
    path: "switch this PC into Steam game mode",
    retry_hint: "Press the Guide button to retry.",
};

pub fn require_approval(banner: &Banner) -> bool {
    require_approval_for(&GUIDE_PROMPT, banner)
}

pub fn require_approval_for(prompt: &Prompt, banner: &Banner) -> bool {
    ask(&load_cfg(), prompt, banner)
}

fn ask(cfg: &Cfg, prompt: &Prompt, banner: &Banner) -> bool {
    if cfg.disabled {
        warn!("approval gate DISABLED (AG_DISABLED) — entering game mode without phone approval");
        return true;
    }

    info!("requesting phone approval to enter game mode...");
    let Ok(mut stream) = UnixStream::connect(&cfg.socket) else {
        warn!(
            "verifier socket {} unreachable; refusing game-mode entry",
            cfg.socket
        );
        banner.show_briefly("Game mode: approval service unreachable");
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(cfg.timeout_secs + 10)));

    let request = serde_json::json!({
        "exe": "game-mode",
        "path": prompt.path,
        "group": "login",
        "title": prompt.title,
        "timeout_secs": cfg.timeout_secs,
    });
    if stream
        .write_all(format!("{request}\n").as_bytes())
        .and_then(|()| stream.flush())
        .is_err()
    {
        warn!("failed to send approval request; refusing game-mode entry");
        banner.show_briefly("Game mode: approval service unreachable");
        return false;
    }

    let mut reader = BufReader::new(stream);

    let Some(ack) = read_json_line(&mut reader) else {
        warn!("no ack from verifier; refusing game-mode entry");
        banner.show_briefly("Game mode: approval service unreachable");
        return false;
    };
    info!(
        "approval request {} created; awaiting the phone",
        ack["id"].as_str().unwrap_or("?")
    );
    banner.show("Approval sent to your phone. Confirm with your fingerprint.");

    let Some(decision) = read_json_line(&mut reader) else {
        warn!("no decision from verifier; refusing game-mode entry");
        banner.show_briefly("Game mode: approval service unreachable");
        return false;
    };
    match decision["status"].as_str().unwrap_or("") {
        "approved" => {
            info!("game-mode entry approved");
            banner.show("Approved. Entering game mode.");
            true
        }
        "denied" => {
            warn!("game-mode entry denied");
            banner.show_briefly("Game mode entry denied");
            false
        }
        "timeout" | "expired" | "unknown" => {
            warn!("approval timed out");
            banner.show_briefly(&format!("Approval timed out. {}", prompt.retry_hint));
            false
        }
        other => {
            warn!("unexpected approval status {other:?}");
            banner.show_briefly("Game mode: unexpected approval response");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::thread;

    const BRIEF: Duration = Duration::from_millis(400);
    const AFTER_BRIEF: Duration = Duration::from_millis(1000);
    const SENT: &str = "Approval sent to your phone. Confirm with your fingerprint.";
    const UNREACHABLE: &str = "Game mode: approval service unreachable";

    struct Scratch {
        socket: PathBuf,
        banner_file: PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("game-mode-ask-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self {
                socket: dir.join("ctrl.sock"),
                banner_file: dir.join("banner"),
            }
        }

        fn shown(&self) -> String {
            fs::read_to_string(&self.banner_file).unwrap()
        }

        fn ask(&self) -> bool {
            let cfg = Cfg {
                socket: self.socket.to_str().unwrap().to_string(),
                timeout_secs: 5,
                disabled: false,
            };
            let banner = Banner::with_notice_time(&self.banner_file, BRIEF);
            ask(&cfg, &GUIDE_PROMPT, &banner)
        }
    }

    fn wait_until_shown(banner_file: &Path, text: &str) {
        for _ in 0..200 {
            if fs::read_to_string(banner_file).is_ok_and(|shown| shown == text) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("{text:?} never appeared");
    }

    fn answer(name: &str, decision: Option<&'static str>) -> (bool, Scratch) {
        let scratch = Scratch::new(name);
        let listener = UnixListener::bind(&scratch.socket).unwrap();
        let banner_file = scratch.banner_file.clone();
        let verifier = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = String::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_line(&mut request)
                .unwrap();
            stream.write_all(b"{\"id\":\"test\"}\n").unwrap();
            wait_until_shown(&banner_file, SENT);
            thread::sleep(AFTER_BRIEF);
            assert_eq!(fs::read_to_string(&banner_file).unwrap(), SENT);
            if let Some(status) = decision {
                writeln!(stream, "{{\"status\":\"{status}\"}}").unwrap();
            }
        });
        let approved = scratch.ask();
        verifier.join().unwrap();
        (approved, scratch)
    }

    fn assert_refused_briefly(approved: bool, scratch: &Scratch, message: &str) {
        assert!(!approved);
        assert_eq!(scratch.shown(), message);
        thread::sleep(AFTER_BRIEF);
        assert_eq!(scratch.shown(), "");
    }

    #[test]
    fn approval_is_announced_until_the_caller_replaces_it() {
        let (approved, scratch) = answer("approved", Some("approved"));
        assert!(approved);
        thread::sleep(AFTER_BRIEF);
        assert_eq!(scratch.shown(), "Approved. Entering game mode.");
    }

    #[test]
    fn denial_is_shown_briefly() {
        let (approved, scratch) = answer("denied", Some("denied"));
        assert_refused_briefly(approved, &scratch, "Game mode entry denied");
    }

    #[test]
    fn timeout_is_shown_briefly_with_the_retry_hint() {
        for status in ["timeout", "expired", "unknown"] {
            let (approved, scratch) = answer(status, Some(status));
            assert_refused_briefly(
                approved,
                &scratch,
                "Approval timed out. Press the Guide button to retry.",
            );
        }
    }

    #[test]
    fn unexpected_status_is_shown_briefly() {
        let (approved, scratch) = answer("unexpected", Some("maybe"));
        assert_refused_briefly(
            approved,
            &scratch,
            "Game mode: unexpected approval response",
        );
    }

    #[test]
    fn lost_verifier_replaces_the_pending_message() {
        let (approved, scratch) = answer("lost", None);
        assert_refused_briefly(approved, &scratch, UNREACHABLE);
    }

    #[test]
    fn missing_verifier_is_shown_briefly() {
        let scratch = Scratch::new("missing");
        let approved = scratch.ask();
        assert_refused_briefly(approved, &scratch, UNREACHABLE);
    }

    #[test]
    fn unwritable_banner_does_not_change_the_decision() {
        let mut scratch = Scratch::new("unwritable");
        scratch.banner_file = scratch.banner_file.join("missing/banner");
        assert!(!scratch.ask());
    }
}
