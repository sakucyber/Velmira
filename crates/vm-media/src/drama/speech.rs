use std::path::Path;

use super::DramaExportError;

/// Synthesizes a local Windows voice to PCM WAV, suitable for `DramaShot::narration`.
pub fn synthesize_narration(text: &str, output: &Path) -> Result<(), DramaExportError> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > super::MAX_SUBTITLE_CHARS {
        return Err(DramaExportError::NarrationText);
    }
    synthesize(text, output)
}

#[cfg(not(windows))]
fn synthesize(_text: &str, _output: &Path) -> Result<(), DramaExportError> {
    Err(DramaExportError::SpeechUnavailable)
}

#[cfg(windows)]
fn synthesize(text: &str, output: &Path) -> Result<(), DramaExportError> {
    use std::{
        fs,
        io::{self, Write},
        process::{Command, Stdio},
    };

    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
try {
    Add-Type -AssemblyName System.Speech
    $engine = New-Object System.Speech.Synthesis.SpeechSynthesizer
    try {
        $reader = New-Object System.IO.StreamReader([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)
        $text = $reader.ReadToEnd()
        $voices = @($engine.GetInstalledVoices() | Where-Object Enabled)
        if ($env:VELMIRA_NARRATION_ZH -eq '1') {
            $voice = $voices | Where-Object { $_.VoiceInfo.Culture.Name -eq 'zh-CN' } | Select-Object -First 1
            if (-not $voice) {
                $voice = $voices | Where-Object { $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq 'zh' } | Select-Object -First 1
            }
            if (-not $voice) { exit 3 }
            $engine.SelectVoice($voice.VoiceInfo.Name)
        } else {
            $voice = $voices | Where-Object { $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq 'en' } | Select-Object -First 1
            if ($voice) { $engine.SelectVoice($voice.VoiceInfo.Name) }
            if ($voices.Count -eq 0) { exit 3 }
        }
        $engine.SetOutputToWaveFile('narration.wav')
        $engine.Speak($text)
    } finally {
        $engine.Dispose()
    }
} catch {
    exit 4
}
"#;

    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let folder = tempfile::Builder::new()
        .prefix(".velmira-speech-")
        .tempdir_in(parent)?;
    let chinese = text
        .chars()
        .any(|ch| matches!(ch, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{323af}'));
    let mut command = Command::new("powershell.exe");
    super::hide_console(&mut command);
    let mut child = command
        .current_dir(folder.path())
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            SCRIPT,
        ])
        .env("VELMIRA_NARRATION_ZH", if chinese { "1" } else { "0" })
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                DramaExportError::SpeechUnavailable
            } else {
                DramaExportError::Io(error)
            }
        })?;
    let write = child
        .stdin
        .take()
        .ok_or(DramaExportError::SpeechFailed)?
        .write_all(text.as_bytes());
    let status = child.wait()?;
    if status.code() == Some(3) {
        let language = if chinese { "中文" } else { "" };
        return Err(DramaExportError::SpeechVoice { language });
    }
    if !status.success() {
        return Err(DramaExportError::SpeechFailed);
    }
    write?;
    let wav_path = folder.path().join("narration.wav");
    let mut wav = fs::File::open(&wav_path)?;
    super::pcm_duration_ms(&mut wav).ok_or(DramaExportError::SpeechFailed)?;
    drop(wav);
    fs::rename(wav_path, output)?;
    Ok(())
}
