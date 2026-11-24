//! Interactive peripheral diagnostics: stereo audio channel test and mouse
//! polling-rate measurement helpers.
//!
//! Audio synthesis generates a clean 16-bit PCM stereo WAV in memory and plays
//! it using native OS utilities (`afplay` on macOS, PowerShell `SoundPlayer` on
//! Windows) to avoid fragile native audio driver build dependencies in CI.

use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::io::Write;
use std::time::{Duration, Instant};

/// Target speaker/headphone channel for stereo audio verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioChannel {
    Left,
    Right,
    Both,
}

/// Generates a short 16-bit PCM stereo WAV buffer (44.1 kHz, 0.45 s) with a
/// smooth fade-in/fade-out sine tone on the requested channel.
pub fn build_stereo_wav(channel: AudioChannel) -> Vec<u8> {
    let sample_rate: u32 = 44_100;
    let duration_samples: usize = (sample_rate as f32 * 0.45) as usize;
    let freq_hz: f32 = match channel {
        AudioChannel::Left => 440.0,
        AudioChannel::Right => 554.37,
        AudioChannel::Both => 523.25,
    };

    let data_bytes = (duration_samples * 4) as u32; // 2 channels * 2 bytes/sample
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);

    // RIFF/WAVE header
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&2u16.to_le_bytes()); // 2 channels (stereo)
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 4).to_le_bytes()); // byte rate
    wav.extend_from_slice(&4u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    let fade_len = (sample_rate as usize / 25).max(1); // ~40 ms envelope
    for i in 0..duration_samples {
        let t = i as f32 / sample_rate as f32;
        let env = if i < fade_len {
            i as f32 / fade_len as f32
        } else if i + fade_len > duration_samples {
            (duration_samples - i) as f32 / fade_len as f32
        } else {
            1.0
        };
        let sample = ((TAU * freq_hz * t).sin() * env * 0.35 * i16::MAX as f32) as i16;
        let (left, right) = match channel {
            AudioChannel::Left => (sample, 0i16),
            AudioChannel::Right => (0i16, sample),
            AudioChannel::Both => (sample, sample),
        };
        wav.extend_from_slice(&left.to_le_bytes());
        wav.extend_from_slice(&right.to_le_bytes());
    }
    wav
}

/// Plays a short stereo verification tone on `channel` asynchronously.
pub fn play_test_tone(channel: AudioChannel) -> Result<()> {
    let wav = build_stereo_wav(channel);
    let mut temp_file = tempfile::Builder::new()
        .prefix("hardware-forge-tone-")
        .suffix(".wav")
        .tempfile()
        .context("No se pudo crear el tono WAV temporal")?;
    temp_file
        .write_all(&wav)
        .context("No se pudo escribir el tono WAV temporal")?;
    temp_file.flush()?;
    let temp_path = temp_file.into_temp_path();

    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("afplay")
                .arg(&temp_path)
                .status();
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let escaped = temp_path.to_string_lossy().replace('\'', "''");
            let script = format!("(New-Object System.Media.SoundPlayer '{escaped}').PlaySync()");
            let _ = std::process::Command::new("powershell")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .status();
        }
        drop(temp_path);
    });
    Ok(())
}

/// Tracks high-frequency mouse movement timestamps to compute live and peak
/// polling rate in Hertz (125 / 500 / 1000+ Hz).
#[derive(Debug, Default)]
pub struct MousePollingTracker {
    events: VecDeque<Instant>,
    pub current_hz: u32,
    pub peak_hz: u32,
}

impl MousePollingTracker {
    /// Records a mouse move event and refreshes the 1-second sliding window Hz.
    pub fn record_move(&mut self) {
        let now = Instant::now();
        self.events.push_back(now);
        let cutoff = now.checked_sub(Duration::from_secs(1)).unwrap_or(now);
        while let Some(&front) = self.events.front() {
            if front < cutoff {
                self.events.pop_front();
            } else {
                break;
            }
        }
        self.current_hz = self.events.len() as u32;
        if self.current_hz > self.peak_hz {
            self.peak_hz = self.current_hz;
        }
    }

    /// Returns live polling rate over the trailing 1-second window (decays to 0 when idle).
    pub fn live_hz(&self) -> u32 {
        let now = Instant::now();
        let cutoff = now.checked_sub(Duration::from_secs(1)).unwrap_or(now);
        self.events.iter().filter(|&&t| t >= cutoff).count() as u32
    }

    /// Resets peak and live counters.
    pub fn reset(&mut self) {
        self.events.clear();
        self.current_hz = 0;
        self.peak_hz = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_stereo_wav_header_and_channels() {
        let wav = build_stereo_wav(AudioChannel::Left);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert!(wav.len() > 44_100);
        // Right channel samples must stay strictly zero when testing Left only.
        for frame in wav[44..].as_chunks::<4>().0.iter().take(1000) {
            let right = i16::from_le_bytes([frame[2], frame[3]]);
            assert_eq!(right, 0);
        }
    }
}
