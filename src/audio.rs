use std::process::Command;

/// An audio output (PulseAudio/PipeWire sink) that an instance can be routed to.
#[derive(Clone)]
pub struct AudioSink {
    /// Sink name, passed to the game as PULSE_SINK
    pub name: String,
    /// Human-readable description shown in the UI
    pub description: String,
}

/// Lists the available audio outputs using `pactl`.
/// Returns an empty list if pactl isn't available or fails.
pub fn scan_audio_sinks() -> Vec<AudioSink> {
    // Text output is used instead of `--format=json` because pactl's JSON
    // output mangles non-ASCII device descriptions. LC_ALL=C keeps the
    // field labels in English.
    let output = match Command::new("pactl")
        .args(["list", "sinks"])
        .env("LC_ALL", "C")
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => {
            println!("[partydeck] audio: couldn't list audio outputs with pactl");
            return Vec::new();
        }
    };

    let mut sinks: Vec<AudioSink> = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("Name: ") {
            sinks.push(AudioSink {
                name: name.to_string(),
                description: name.to_string(),
            });
        } else if let Some(desc) = line.strip_prefix("Description: ") {
            if let Some(sink) = sinks.last_mut() {
                sink.description = desc.to_string();
            }
        }
    }
    sinks
}
