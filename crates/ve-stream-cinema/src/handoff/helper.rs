//! VideoEngine's provider launcher, scoped to one browser session.
use std::{
    env,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

pub(super) struct Helper {
    child: Child,
    port: u16,
}

impl Helper {
    pub(super) fn port(slot: &mut Option<Self>) -> Option<u16> {
        if let Some(helper) = slot
            && matches!(helper.child.try_wait(), Ok(None))
        {
            return Some(helper.port);
        }
        *slot = None;
        // Use the add-on's bin/ path. The development build symlinks the
        // executable to target/ so current_exe() would miss the package.
        let executable = PathBuf::from(env::args_os().next()?);
        let script = executable.parent()?.parent()?.join("sc-helper.py");
        *slot = Self::start(&script);
        slot.as_ref().map(|helper| helper.port)
    }

    fn start(script: &Path) -> Option<Self> {
        if !script.is_absolute() || !script.is_file() {
            return None;
        }
        let child = Command::new("/usr/bin/python3")
            .arg("-IB")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut service = Self { child, port: 0 };
        let stdout = service.child.stdout.take()?;
        let mut line = String::new();
        BufReader::new(stdout.take(7)).read_line(&mut line).ok()?;
        service.port = line.strip_suffix('\n')?.parse().ok()?;
        if service.port == 0 || service.child.try_wait().ok()?.is_some() {
            return None;
        }
        Some(service)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        // EOF asks the provider to release its sessions. Bound teardown
        // even if the native module hangs while closing a connection.
        self.child.stdin.take();
        for _ in 0..10 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn one_helper_per_session_without_a_real_provider_or_network() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake.py");
    std::fs::write(
        &script,
        "import sys\nprint(12345, flush=True)\nsys.stdin.read(1)\n",
    )
    .unwrap();
    let mut slot = Some(Helper::start(&script).unwrap());
    assert_eq!(Helper::port(&mut slot), Some(12345));
    std::fs::remove_file(script).unwrap();
    assert_eq!(Helper::port(&mut slot), Some(12345));
}
