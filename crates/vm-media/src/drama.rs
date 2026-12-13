//! Exports a sequence of illustrated shots as a vertical motion comic.

mod budget;
mod captions;
mod speech;
mod wav;

use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
};

use ab_glyph::FontRef;

use crate::{decode_page, MAX_IMAGE_BYTES, MAX_OUTPUT_EDGE};

pub use speech::synthesize_narration;

const WIDTH: u32 = 720;
const HEIGHT: u32 = 1280;
const FPS: u32 = 24;
const MAX_SHOTS: usize = 60;
const MIN_DURATION_MS: u32 = 1_000;
const MAX_DURATION_MS: u32 = 60_000;
const MAX_AUDIO_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SUBTITLE_CHARS: usize = 300;

#[derive(Clone, Copy, Debug)]
pub struct DramaShot<'a> {
    pub image: &'a Path,
    pub subtitle: &'a str,
    /// An optional PCM WAV file. Long narration extends the shot up to 60 seconds.
    pub narration: Option<&'a Path>,
    pub duration_ms: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum DramaExportError {
    #[error("导出已取消")]
    Cancelled,
    #[error("内存余量不足，导出已停止。请关闭其他创作任务后重试。")]
    MemoryBudget,
    #[error("漫剧需要 1 至 {MAX_SHOTS} 个镜头")]
    ShotCount,
    #[error("第 {shot} 个镜头的时长必须为 1 至 60 秒")]
    ShotDuration { shot: usize },
    #[error("第 {shot} 个镜头的字幕超过 {MAX_SUBTITLE_CHARS} 字")]
    SubtitleLength { shot: usize },
    #[error("字幕字体无法读取")]
    SubtitleFont,
    #[error("第 {shot} 个镜头的图片无法读取：{source}")]
    ShotImage {
        shot: usize,
        #[source]
        source: crate::MediaError,
    },
    #[error("无法打开第 {shot} 个镜头的图片：{source}")]
    ShotImageFile {
        shot: usize,
        #[source]
        source: io::Error,
    },
    #[error("第 {shot} 个镜头旁白需要可读取且不超过 60 秒的 PCM WAV 文件")]
    Narration { shot: usize },
    #[error("旁白文本需要 1 至 {MAX_SUBTITLE_CHARS} 字")]
    NarrationText,
    #[error("系统旁白当前需要 Windows 和本地语音包")]
    SpeechUnavailable,
    #[error("找不到已安装的 Windows {language}语音，请在系统设置中添加语音包")]
    SpeechVoice { language: &'static str },
    #[error("Windows 语音合成未能生成旁白")]
    SpeechFailed,
    #[error("无法启动 FFmpeg，请安装含 libx264 的 FFmpeg 并加入 PATH，或设置 VELMIRA_FFMPEG")]
    FfmpegUnavailable,
    #[error("FFmpeg {step}失败：{message}")]
    Ffmpeg { step: String, message: String },
    #[error("漫剧导出文件操作失败：{0}")]
    Io(#[from] io::Error),
    #[error("无法写入视频画面：{0}")]
    Image(#[from] image::ImageError),
}

/// Checks whether FFmpeg can launch and encode H.264. Run this outside hot UI paths.
pub fn ffmpeg_available() -> bool {
    ffmpeg_command()
        .arg("-encoders")
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .any(|line| line.split_whitespace().nth(1) == Some("libx264"))
        })
}

/// Returns the duration of a PCM WAV accepted by the exporter.
pub fn narration_duration_ms(path: &Path) -> Option<u32> {
    pcm_duration_ms(&mut File::open(path).ok()?)
}

fn pcm_duration_ms(file: &mut File) -> Option<u32> {
    wav::pcm_duration_ms(file, MAX_AUDIO_BYTES)
        .filter(|value| (1..=MAX_DURATION_MS).contains(value))
}

/// Creates an H.264/AAC MP4 at `output` and reports completed shots and total shots.
///
/// Subtitles are rendered from the supplied TTF or OTF font. The output is
/// replaced only after every shot has been rendered and the final MP4 is ready.
pub fn export_mp4(
    shots: &[DramaShot<'_>],
    subtitle_font: &[u8],
    output: &Path,
    progress: impl FnMut(usize, usize),
) -> Result<(), DramaExportError> {
    export_mp4_cancellable(
        shots,
        subtitle_font,
        output,
        progress,
        &AtomicBool::new(false),
    )
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), DramaExportError> {
    if cancel.load(Ordering::Acquire) {
        Err(DramaExportError::Cancelled)
    } else {
        Ok(())
    }
}

/// Interrupts the current encoder and discards the temporary export on cancellation.
pub fn export_mp4_cancellable(
    shots: &[DramaShot<'_>],
    subtitle_font: &[u8],
    output: &Path,
    mut progress: impl FnMut(usize, usize),
    cancel: &AtomicBool,
) -> Result<(), DramaExportError> {
    check_cancel(cancel)?;
    validate_shots(shots)?;
    static EXPORT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _slot = match EXPORT.try_lock() {
        Ok(slot) => slot,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return Err(DramaExportError::MemoryBudget),
    };
    let font = if shots.iter().any(|shot| !shot.subtitle.trim().is_empty()) {
        Some(FontRef::try_from_slice(subtitle_font).map_err(|_| DramaExportError::SubtitleFont)?)
    } else {
        None
    };
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let scratch = tempfile::Builder::new()
        .prefix(".velmira-drama-")
        .tempdir_in(parent)?;
    let folder = scratch.path();
    let mut playlist = File::create(folder.join("shots.ffconcat"))?;
    writeln!(playlist, "ffconcat version 1.0")?;
    progress(0, shots.len());
    for (index, shot) in shots.iter().enumerate() {
        let filename = format!("shot-{index:03}.ts");
        check_cancel(cancel)?;
        render_shot(
            folder,
            *shot,
            font.as_ref(),
            index,
            shots.len(),
            &filename,
            cancel,
        )?;
        writeln!(playlist, "file '{filename}'")?;
        progress(index + 1, shots.len());
    }
    drop(playlist);

    let mut command = ffmpeg_command();
    command.current_dir(folder).args([
        "-f",
        "concat",
        "-safe",
        "1",
        "-i",
        "shots.ffconcat",
        "-fflags",
        "+genpts",
        "-c",
        "copy",
        "-bsf:a",
        "aac_adtstoasc",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
        "result.mp4",
    ]);
    run_ffmpeg(command, "合成视频", cancel)?;
    check_cancel(cancel)?;
    fs::rename(folder.join("result.mp4"), output)?;
    Ok(())
}

fn validate_shots(shots: &[DramaShot<'_>]) -> Result<(), DramaExportError> {
    if !(1..=MAX_SHOTS).contains(&shots.len()) {
        return Err(DramaExportError::ShotCount);
    }
    for (index, shot) in shots.iter().enumerate() {
        if !(MIN_DURATION_MS..=MAX_DURATION_MS).contains(&shot.duration_ms) {
            return Err(DramaExportError::ShotDuration { shot: index + 1 });
        }
        if shot.subtitle.chars().count() > MAX_SUBTITLE_CHARS {
            return Err(DramaExportError::SubtitleLength { shot: index + 1 });
        }
    }
    Ok(())
}

fn render_shot(
    folder: &Path,
    shot: DramaShot<'_>,
    font: Option<&FontRef<'_>>,
    index: usize,
    total: usize,
    filename: &str,
    cancel: &AtomicBool,
) -> Result<(), DramaExportError> {
    let bytes = read_shot_image(shot.image).map_err(|source| DramaExportError::ShotImageFile {
        shot: index + 1,
        source,
    })?;
    let decoded =
        decode_page(&bytes, MAX_OUTPUT_EDGE).map_err(|source| DramaExportError::ShotImage {
            shot: index + 1,
            source,
        })?;
    drop(bytes);
    let background = image::RgbaImage::from_raw(decoded.width, decoded.height, decoded.pixels)
        .ok_or(DramaExportError::ShotImage {
            shot: index + 1,
            source: crate::MediaError::InvalidBuffer,
        })?;
    background.save(folder.join("picture.png"))?;
    drop(background);
    check_cancel(cancel)?;

    let mut duration_ms = shot.duration_ms;
    if let Some(path) = shot.narration {
        let mut file =
            File::open(path).map_err(|_| DramaExportError::Narration { shot: index + 1 })?;
        let wav =
            pcm_duration_ms(&mut file).ok_or(DramaExportError::Narration { shot: index + 1 })?;
        duration_ms = duration_ms.max(wav);
        file.rewind()?;
        let bytes = io::copy(
            &mut file.take(MAX_AUDIO_BYTES + 1),
            &mut File::create(folder.join("narration.wav"))?,
        )?;
        if bytes > MAX_AUDIO_BYTES {
            return Err(DramaExportError::Narration { shot: index + 1 });
        }
    }
    let frames = (duration_ms * FPS).div_ceil(1_000);
    let duration = format!("{:.6}", f64::from(frames) / f64::from(FPS));

    let overlays = font.map_or(Ok(0), |font| {
        captions::write_pages(folder, font, shot.subtitle)
    })?;
    let mut command = ffmpeg_command();
    command
        .current_dir(folder)
        .args(["-threads", "1", "-i", "picture.png"]);
    for page in 0..overlays {
        command.args(["-i", &format!("captions-{page}.png")]);
    }
    if shot.narration.is_some() {
        command.args(["-i", "narration.wav"]);
    } else {
        command.args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=mono"]);
    }
    let filter = shot_filter(index, total, frames, overlays);
    command
        .args(["-filter_complex_threads", "1", "-filter_complex"])
        .arg(filter)
        .args(["-map", "[video]", "-map"])
        .arg(format!("{}:a", overlays + 1))
        .args([
            "-af",
            "aresample=48000,apad",
            "-c:v",
            "libx264",
            // Keep encoder and look-ahead buffers small even on many-core CPUs.
            "-threads",
            "1",
            "-preset",
            "veryfast",
            "-tune",
            "zerolatency",
            "-x264-params",
            "ref=1:rc-lookahead=0",
            "-crf",
            "22",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-ac",
            "1",
            "-t",
            &duration,
            "-f",
            "mpegts",
            filename,
        ]);
    run_ffmpeg(command, &format!("渲染镜头 {}", index + 1), cancel)
}

fn read_shot_image(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn shot_filter(index: usize, total: usize, frames: u32, overlays: usize) -> String {
    let range = frames - 1;
    let zoom = if index.is_multiple_of(2) {
        format!("1+0.07*on/{range}")
    } else {
        format!("1.07-0.07*on/{range}")
    };
    // Crop before scaling. A panorama must not create an enormous intermediate
    // surface. Modest oversampling keeps subpixel camera moves smooth.
    let width = WIDTH * 3 / 2;
    let height = HEIGHT * 3 / 2;
    let mut filter = format!(
        "[0:v]crop='min(iw,ih*9/16)':'min(ih,iw*16/9)',scale={width}:{height},setsar=1,\
         zoompan=z='{zoom}':x='(iw-iw/zoom)/2':y='(ih-ih/zoom)/2':d={frames}:s={WIDTH}x{HEIGHT}:fps={FPS}[shot0]"
    );
    for page in 0..overlays {
        let first = page * frames as usize / overlays;
        let end = ((page + 1) * frames as usize / overlays).max(first + 1);
        let caption = page + 1;
        filter.push_str(&format!(
            ";[shot{page}][{caption}:v]overlay=(main_w-overlay_w)/2:main_h-overlay_h-96:\
             enable='gte(n,{first})*lt(n,{end})'[shot{caption}]"
        ));
    }
    filter.push_str(&format!(";[shot{overlays}]format=yuv420p"));
    if index > 0 {
        filter.push_str(",fade=in:0:4");
    }
    if index + 1 < total {
        filter.push_str(&format!(",fade=out:{}:4", frames - 4));
    }
    filter.push_str("[video]");
    filter
}

fn ffmpeg_command() -> Command {
    let executable = std::env::var_os("VELMIRA_FFMPEG")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map_or_else(|| OsString::from("ffmpeg"), PathBuf::into_os_string);
    let mut command = Command::new(executable);
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    #[cfg(windows)]
    hide_console(&mut command);
    command
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

fn run_ffmpeg(
    mut command: Command,
    step: &str,
    cancel: &AtomicBool,
) -> Result<(), DramaExportError> {
    check_cancel(cancel)?;
    // A temporary file avoids blocking on a full pipe when the encoder emits
    // a long diagnostic and keeps the in-memory error message small.
    if !budget::fits(None) {
        return Err(DramaExportError::MemoryBudget);
    }
    let mut errors = tempfile::tempfile()?;
    let mut child = command
        .stdout(Stdio::null())
        .stderr(errors.try_clone()?)
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                DramaExportError::FfmpegUnavailable
            } else {
                DramaExportError::Io(error)
            }
        })?;
    let status = loop {
        let stopped = cancel.load(Ordering::Acquire);
        if stopped || !budget::fits(Some(&child)) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if stopped {
                DramaExportError::Cancelled
            } else {
                DramaExportError::MemoryBudget
            });
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(15)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.into());
            }
        }
    };
    if !status.success() {
        errors.rewind()?;
        let mut bytes = Vec::new();
        errors.take(3200).read_to_end(&mut bytes)?;
        let stderr = String::from_utf8_lossy(&bytes);
        let stderr = stderr.trim();
        let message = if stderr.is_empty() {
            status.to_string()
        } else {
            stderr.chars().take(800).collect()
        };
        return Err(DramaExportError::Ffmpeg {
            step: step.to_owned(),
            message,
        });
    }
    Ok(())
}
