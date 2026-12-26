//! Which microphones are in use, to tell dictating a prompt from pasting one
//! (see [`crate::writing::Dictation`]).
//!
//! Only *whether* one is: the systems below keep a note of that for their own microphone
//! indicators. Hindsight never opens a microphone and can't hear anything. The names here are
//! compared from one second to the next, in memory, and go nowhere.

use std::collections::BTreeSet;

/// Something that tells one use of a microphone from another.
pub type InUse = BTreeSet<String>;

/// Windows notes which app uses the microphone, for the indicator in the taskbar: an app that
/// started and hasn't stopped. This only reads those notes.
#[cfg(windows)]
pub async fn in_use() -> InUse {
    const NOTES: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
    let mut out = InUse::new();
    for path in [NOTES.to_string(), format!(r"{NOTES}\NonPackaged")] {
        let Ok(notes) = windows_registry::CURRENT_USER.open(&path) else {
            continue;
        };
        let Ok(apps) = notes.keys() else { continue };
        for app in apps {
            let time = |name| notes.open(&app).and_then(|k| k.get_u64(name)).ok();
            if using(time("LastUsedTimeStart"), time("LastUsedTimeStop")) {
                out.insert(app);
            }
        }
    }
    out
}

/// Windows writes a stop time of 0 when an app starts.
#[cfg(any(windows, test))]
fn using(start: Option<u64>, stop: Option<u64>) -> bool {
    start.is_some_and(|t| t > 0) && stop == Some(0)
}

/// ALSA says which sound devices are running. Sound servers (PipeWire, PulseAudio) close a
/// microphone a few seconds after its last use. A Bluetooth one isn't listed.
#[cfg(target_os = "linux")]
pub async fn in_use() -> InUse {
    running(std::path::Path::new("/proc/asound"))
}

/// The capture devices (`card0/pcm0c/sub0`) under `root` that are running.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn running(root: &std::path::Path) -> InUse {
    let inside = |dir: &std::path::Path, wanted: fn(&str) -> bool| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|f| f.file_name().to_str().is_some_and(wanted))
            .map(|f| f.path())
            .collect::<Vec<_>>()
    };
    let mut out = InUse::new();
    // `card0` is a folder, and `cards` a file.
    for card in inside(root, |n| n.starts_with("card") && n != "cards") {
        for device in inside(&card, |n| n.starts_with("pcm") && n.ends_with('c')) {
            for sub in inside(&device, |n| n.starts_with("sub")) {
                let status = std::fs::read_to_string(sub.join("status")).unwrap_or_default();
                if status.lines().any(|l| l.trim() == "state: RUNNING") {
                    out.insert(sub.to_string_lossy().into_owned());
                }
            }
        }
    }
    out
}

/// macOS stays awake for a microphone in use, and `pmset` lists what keeps it awake. Needs no
/// permission. Anything unexpected reads as none in use.
#[cfg(target_os = "macos")]
pub async fn in_use() -> InUse {
    let asked = tokio::process::Command::new("/usr/bin/pmset")
        .args(["-g", "assertions"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(2), asked).await {
        Ok(Ok(out)) => assertions(&String::from_utf8_lossy(&out.stdout)),
        _ => InUse::new(),
    }
}

/// The ids of the assertions held for a microphone (`Resources: audio-in …`).
#[cfg(any(target_os = "macos", test))]
fn assertions(listed: &str) -> InUse {
    let mut out = InUse::new();
    let mut id = None;
    for line in listed.lines() {
        let line = line.trim();
        if line.starts_with("pid ") {
            // pid 235(coreaudiod): [0x0000a5b200018c35] 00:00:07 PreventUserIdleSystemSleep …
            id = line
                .split_once('[')
                .and_then(|(_, rest)| rest.split_once(']'))
                .map(|(id, _)| id.to_string());
        } else if line.starts_with("Resources:") && line.contains("audio-in") {
            out.extend(id.take());
        }
    }
    out
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub async fn in_use() -> InUse {
    InUse::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_that_started_and_did_not_stop_is_using_it() {
        assert!(using(Some(134_000_000), Some(0)));
        assert!(!using(Some(134_000_000), Some(134_000_009)));
        // Allowed to, but never did.
        assert!(!using(None, None));
        assert!(!using(Some(0), Some(0)));
    }

    #[test]
    fn a_mac_kept_awake_by_a_microphone_is_using_it() {
        let listed = r#"
Assertion status system-wide:
   PreventUserIdleSystemSleep     1
Listed by owning process:
   pid 412(powerd): [0x0000a5a600088c01] 01:12:40 PreventUserIdleSystemSleep named: "Powerd - Prevent sleep while display is on"
   pid 235(coreaudiod): [0x0000a5b200018c35] 00:00:07 PreventUserIdleSystemSleep named: "com.apple.audio.BuiltInMicrophoneDevice.context.preventuseridlesleep"
	Created for PID: 9120.
	Resources: audio-in BuiltInMicrophoneDevice
   pid 235(coreaudiod): [0x0000a5b200018c36] 00:03:00 PreventUserIdleSystemSleep named: "com.apple.audio.BuiltInSpeakerDevice.context.preventuseridlesleep"
	Created for PID: 801.
	Resources: audio-out BuiltInSpeakerDevice
"#;
        assert_eq!(
            assertions(listed),
            InUse::from(["0x0000a5b200018c35".to_string()])
        );
        assert_eq!(assertions(""), InUse::new());
    }

    #[cfg(unix)]
    #[test]
    fn a_running_capture_device_is_in_use() {
        let root = std::env::temp_dir().join(format!("hindsight-asound-{}", uuid::Uuid::now_v7()));
        for (sub, status) in [
            ("card0/pcm0c/sub0", "state: RUNNING\nowner_pid   : 1200\n"),
            ("card1/pcm0c/sub0", "closed\n"),
            // Playing sound.
            ("card0/pcm0p/sub0", "state: RUNNING\n"),
        ] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
            std::fs::write(root.join(sub).join("status"), status).unwrap();
        }
        let mic = root.join("card0/pcm0c/sub0").to_string_lossy().into_owned();
        assert_eq!(running(&root), InUse::from([mic]));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(running(&root), InUse::new());
    }
}
