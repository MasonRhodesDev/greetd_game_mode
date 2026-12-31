use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime};

use tracing::{info, warn};

const NOTICE_TIME: Duration = Duration::from_secs(10);

#[derive(Clone, PartialEq)]
struct Message {
    text: String,
    written: SystemTime,
}

#[derive(Clone)]
pub struct Banner {
    path: PathBuf,
    notice_time: Duration,
    latest: Arc<Mutex<Option<Message>>>,
}

impl Banner {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_notice_time(path, NOTICE_TIME)
    }

    pub fn with_notice_time(path: impl Into<PathBuf>, notice_time: Duration) -> Self {
        Self {
            path: path.into(),
            notice_time,
            latest: Arc::default(),
        }
    }

    pub fn show(&self, text: &str) {
        self.replace(text);
    }

    pub fn show_briefly(&self, text: &str) {
        let Some(message) = self.replace(text) else {
            return;
        };
        let banner = self.clone();
        thread::spawn(move || {
            thread::sleep(banner.notice_time);
            let _latest = banner.lock();
            banner.erase_if_showing(&message);
        });
    }

    pub fn clear(&self) {
        if let Some(message) = self.lock().take() {
            self.erase_if_showing(&message);
        }
    }

    pub fn clear_after_notice_time(&self) {
        if self.lock().is_some() {
            thread::sleep(self.notice_time);
            self.clear();
        }
    }

    pub fn clear_leftover(&self) {
        let _latest = self.lock();
        self.erase();
    }

    fn lock(&self) -> MutexGuard<'_, Option<Message>> {
        self.latest.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn replace(&self, text: &str) -> Option<Message> {
        info!("greeter: {text}");
        let mut latest = self.lock();
        *latest = fs::write(&self.path, text)
            .and_then(|()| read_message(&self.path))
            .inspect_err(|e| warn!("cannot show a message in {}: {e}", self.path.display()))
            .ok();
        latest.clone()
    }

    fn erase_if_showing(&self, message: &Message) {
        if read_message(&self.path).is_ok_and(|showing| showing == *message) {
            self.erase();
        }
    }

    fn erase(&self) {
        let erased = File::options()
            .write(true)
            .truncate(true)
            .open(&self.path)
            .map(drop);
        if let Err(e) = erased {
            if e.kind() != io::ErrorKind::NotFound {
                warn!("cannot clear {}: {e}", self.path.display());
            }
        }
    }
}

fn read_message(path: &Path) -> io::Result<Message> {
    Ok(Message {
        written: fs::metadata(path)?.modified()?,
        text: fs::read_to_string(path)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRIEF: Duration = Duration::from_millis(400);
    const AFTER_BRIEF: Duration = Duration::from_millis(1000);

    fn scratch(name: &str) -> (PathBuf, Banner) {
        let dir = std::env::temp_dir().join(format!("game-mode-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("banner");
        (path.clone(), Banner::with_notice_time(path, BRIEF))
    }

    fn shown(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn brief_message_goes_away() {
        let (path, banner) = scratch("banner-brief");
        banner.show_briefly("denied");
        assert_eq!(shown(&path), "denied");
        thread::sleep(AFTER_BRIEF);
        assert_eq!(shown(&path), "");
    }

    #[test]
    fn brief_message_does_not_take_the_countdown_with_it() {
        let (path, banner) = scratch("banner-countdown");
        banner.show_briefly("denied");
        banner.show("Entering game mode in 5s");
        thread::sleep(AFTER_BRIEF);
        assert_eq!(shown(&path), "Entering game mode in 5s");
        banner.clear();
        assert_eq!(shown(&path), "");
    }

    #[test]
    fn repeated_message_gets_its_own_full_time() {
        let (path, banner) = scratch("banner-repeat");
        banner.show_briefly("denied");
        thread::sleep(BRIEF / 2);
        banner.show("denied");
        thread::sleep(AFTER_BRIEF);
        assert_eq!(shown(&path), "denied");
    }

    #[test]
    fn message_of_another_process_survives() {
        let (path, banner) = scratch("banner-other");
        banner.show_briefly("denied");
        thread::sleep(BRIEF / 2);
        fs::write(&path, "sent by the other daemon").unwrap();
        banner.clear();
        thread::sleep(AFTER_BRIEF);
        assert_eq!(shown(&path), "sent by the other daemon");
    }

    #[test]
    fn leftover_of_an_earlier_run_is_cleared() {
        let (path, banner) = scratch("banner-leftover");
        banner.clear_leftover();
        assert!(!path.exists());
        fs::write(&path, "Entering game mode…").unwrap();
        banner.clear_leftover();
        assert_eq!(shown(&path), "");
    }
}
