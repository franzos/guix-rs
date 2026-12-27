//! `SIGTERM` → 5s → `SIGKILL`. The child is unreaped until `wait()` returns,
//! so its pid can't be reused before the last signal.

use std::time::Duration;

use nix::sys::signal::{kill, killpg, Signal};
use nix::unistd::Pid;
use tokio::process::Child;
use tokio::time::timeout;

pub(crate) const KILL_GRACE: Duration = Duration::from_secs(5);

/// Exit code encoded `128 + signum` on signal-termination.
///
/// `kill_group`: the child is its own process-group leader (spawned with
/// `setsid`), so signal the whole group. `guix pull` forks git/substitute
/// workers that hold the event pipe open; killing only the leader leaves
/// them alive and the reader never sees EOF.
pub(crate) async fn graceful_kill(child: &mut Child, kill_group: bool) -> Option<i32> {
    let Some(pid) = child.id() else {
        return child.wait().await.ok().map(status_to_code);
    };
    let Ok(pid_i32) = i32::try_from(pid) else {
        return child.wait().await.ok().map(status_to_code);
    };
    let pid = Pid::from_raw(pid_i32);

    // Also when the child has exited: its group may still have members.
    signal(pid, Signal::SIGTERM, kill_group);

    match timeout(KILL_GRACE, child.wait()).await {
        Ok(Ok(status)) => Some(status_to_code(status)),
        Ok(Err(_)) => None,
        Err(_) => {
            signal(pid, Signal::SIGKILL, kill_group);
            let _ = child.start_kill();
            child.wait().await.ok().map(status_to_code)
        }
    }
}

/// `SIGTERM` for what is left of a group whose leader is already reaped.
/// Any remaining member keeps the group id reserved.
pub(crate) fn terminate_group(leader: u32) {
    if let Ok(pid) = i32::try_from(leader) {
        signal(Pid::from_raw(pid), Signal::SIGTERM, true);
    }
}

fn signal(pid: Pid, sig: Signal, group: bool) {
    if group {
        // Leader shares the group, so this reaches it and every worker.
        let _ = killpg(pid, sig);
    } else {
        let _ = kill(pid, sig);
    }
}

fn status_to_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    -1
}
