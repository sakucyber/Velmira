//! Single-voice playback. HTTP, decoding and device writes run on a worker.
//! Both backends bound queued audio and respond to stop during playback.
use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use crossbeam_channel::{bounded, Receiver};
use eframe::egui;
use vm_ai::cast::{Card, Tone};
use zeroize::Zeroizing;

#[derive(Clone)]
pub struct Voice {
    pub endpoint: String,
    pub key: Zeroizing<String>,
    pub model: String,
    pub voices: String,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            key: Zeroizing::default(),
            model: "gpt-4o-mini-tts".into(),
            voices: "alloy,coral,nova,onyx,sage".into(),
        }
    }
}

impl Voice {
    pub fn configured(&self) -> bool {
        !self.endpoint.trim().is_empty()
            && !self.model.trim().is_empty()
            && self.voices.split(',').any(|name| !name.trim().is_empty())
    }

    pub fn select(&self, card: Option<&Card>) -> String {
        let options: Vec<_> = self
            .voices
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if options.is_empty() {
            return String::new();
        }
        let index = match card.map(|c| c.tone).unwrap_or_default() {
            Tone::Neutral => 0,
            Tone::Warm => 1,
            Tone::Bright => 2,
            Tone::Deep => 3,
            Tone::Calm => 4,
        };
        options[index % options.len()].to_owned()
    }
}

pub enum Clip {
    Speak {
        text: String,
        voice: String,
        save: Option<PathBuf>,
    },
    Saved(PathBuf),
}

type Playback = (Arc<AtomicBool>, Receiver<Result<(), String>>);

pub struct Audio {
    #[cfg(target_os = "android")]
    device: android_activity::AndroidApp,
    active: Option<Playback>,
    page: bool,
    #[cfg(test)]
    pub silent_test_output: bool,
    pub error: Option<String>,
}

impl Audio {
    pub fn new(#[cfg(target_os = "android")] device: android_activity::AndroidApp) -> Self {
        Self {
            #[cfg(target_os = "android")]
            device,
            active: None,
            page: false,
            #[cfg(test)]
            silent_test_output: false,
            error: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.active.is_some()
    }

    pub fn stop_page(&mut self) {
        if self.page {
            self.stop();
        }
    }

    pub fn play_page(&mut self, ctx: &egui::Context, config: &Voice, clips: Vec<Clip>) {
        self.play(ctx, config, clips);
        self.page = true;
    }

    pub fn stop(&mut self) {
        self.page = false;
        if let Some((cancel, _)) = self.active.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    pub fn poll(&mut self) {
        let Some((_, receive)) = &self.active else {
            return;
        };
        match receive.try_recv() {
            Ok(result) => {
                self.active = None;
                self.error = result.err();
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
            Err(_) => {
                self.active = None;
                self.error = Some("朗读任务已中断".into());
            }
        }
    }

    pub fn play(&mut self, ctx: &egui::Context, config: &Voice, clips: Vec<Clip>) {
        if clips.is_empty() {
            return;
        }
        self.stop();
        self.error = None;
        let config = config.clone();
        #[cfg(test)]
        let silent = self.silent_test_output;
        let ctx = ctx.clone();
        let (send, receive) = bounded(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&cancel);
        #[cfg(target_os = "android")]
        let device = self.device.clone();
        let result = std::thread::Builder::new()
            .name("velmira-speech".into())
            .spawn(move || {
                let result = (|| {
                    // Open the sink only on receipt of audio, so a slow service
                    // never keeps the output device or a silent stream open.
                    let mut sink = None;
                    let mut output = |bytes: &[u8]| -> Result<(), String> {
                        if stopped.load(Ordering::Acquire) {
                            return Err("已停止".into());
                        }
                        #[cfg(test)]
                        if silent {
                            return Ok(());
                        }
                        if sink.is_none() {
                            sink = Some(platform::Output::open(
                                #[cfg(target_os = "android")]
                                device.clone(),
                                Arc::clone(&stopped),
                            )?);
                        }
                        sink.as_mut().unwrap().write(bytes)
                    };
                    for clip in clips {
                        if stopped.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        match clip {
                            Clip::Speak { text, voice, save } => {
                                let mut recording = save
                                    .as_ref()
                                    .map(|path| {
                                        tempfile::NamedTempFile::new_in(
                                            path.parent()
                                                .unwrap_or_else(|| std::path::Path::new(".")),
                                        )
                                    })
                                    .transpose()
                                    .map_err(|e| e.to_string())?;
                                vm_ai::reading::stream_speech_until(
                                    &config.endpoint,
                                    config.key.to_string(),
                                    &config.model,
                                    &voice,
                                    &text,
                                    &stopped,
                                    |chunk| {
                                        if let Some(file) = &mut recording {
                                            file.write_all(chunk).map_err(|e| e.to_string())?;
                                        }
                                        output(chunk)
                                    },
                                )?;
                                if let (Some(file), Some(path)) = (recording, save) {
                                    file.persist(path).map_err(|e| e.to_string())?;
                                }
                            }
                            Clip::Saved(path) => {
                                let mut file =
                                    std::fs::File::open(path).map_err(|e| e.to_string())?;
                                let mut buffer = [0; 4800];
                                loop {
                                    let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
                                    if n == 0 {
                                        break;
                                    }
                                    output(&buffer[..n])?;
                                }
                            }
                        }
                    }
                    if let Some(sink) = sink {
                        sink.finish()?;
                    }
                    Ok(())
                })();
                let _ = send.send(result);
                ctx.request_repaint();
            });
        match result {
            Ok(_) => self.active = Some((cancel, receive)),
            Err(error) => self.error = Some(error.to_string()),
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(not(target_os = "android"))]
mod platform {
    use super::*;
    use cpal::{
        traits::{DeviceTrait, HostTrait, StreamTrait},
        FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    };
    use crossbeam_channel::{SendTimeoutError, Sender};

    pub struct Output {
        _stream: Stream,
        send: Sender<i16>,
        stop: Arc<AtomicBool>,
        failed: Arc<AtomicBool>,
    }

    impl Output {
        pub fn open(stop: Arc<AtomicBool>) -> Result<Self, String> {
            let device = cpal::default_host()
                .default_output_device()
                .ok_or("没有可用的音频设备")?;
            let config = device.default_output_config().map_err(|e| e.to_string())?;
            match config.sample_format() {
                SampleFormat::F32 => Self::build::<f32>(device, config.into(), stop),
                SampleFormat::I16 => Self::build::<i16>(device, config.into(), stop),
                SampleFormat::U16 => Self::build::<u16>(device, config.into(), stop),
                SampleFormat::I32 => Self::build::<i32>(device, config.into(), stop),
                _ => Err("输出设备不支持此音频格式".into()),
            }
        }

        fn build<T: SizedSample + FromSample<i16>>(
            device: cpal::Device,
            config: StreamConfig,
            stop: Arc<AtomicBool>,
        ) -> Result<Self, String> {
            let channels = usize::from(config.channels);
            let rate = config.sample_rate.0;
            let (send, receive) = bounded(12_000);
            let failed = Arc::new(AtomicBool::new(false));
            let error = Arc::clone(&failed);
            let cancelled = Arc::clone(&stop);
            let mut phase = rate;
            let mut sample = 0;
            let stream = device
                .build_output_stream(
                    &config,
                    move |data: &mut [T], _| {
                        if cancelled.load(Ordering::Acquire) {
                            data.fill(T::EQUILIBRIUM);
                            return;
                        }
                        for frame in data.chunks_mut(channels) {
                            while phase >= rate {
                                sample = receive.try_recv().unwrap_or(0);
                                phase -= rate;
                            }
                            phase += 24_000;
                            frame.fill(T::from_sample(sample));
                        }
                    },
                    move |_| error.store(true, Ordering::Release),
                    None,
                )
                .map_err(|e| e.to_string())?;
            stream.play().map_err(|e| e.to_string())?;
            Ok(Self {
                _stream: stream,
                send,
                stop,
                failed,
            })
        }

        fn check(&self) -> Result<(), String> {
            if self.stop.load(Ordering::Acquire) || self.failed.load(Ordering::Acquire) {
                return Err("音频播放已中断".into());
            }
            Ok(())
        }

        pub fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
            for chunk in bytes.as_chunks::<2>().0 {
                let sample = i16::from_le_bytes([chunk[0], chunk[1]]);
                loop {
                    self.check()?;
                    match self.send.send_timeout(sample, Duration::from_millis(40)) {
                        Ok(_) => break,
                        Err(SendTimeoutError::Disconnected(_)) => {
                            return Err("音频设备已断开".into())
                        }
                        Err(SendTimeoutError::Timeout(_)) => {}
                    }
                }
            }
            Ok(())
        }

        pub fn finish(self) -> Result<(), String> {
            while !self.send.is_empty() {
                self.check()?;
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(80));
            Ok(())
        }
    }
}

#[cfg(target_os = "android")]
mod platform {
    use super::*;
    use android_activity::AndroidApp;
    pub struct Output {
        device: AndroidApp,
        id: i32,
        stop: Arc<AtomicBool>,
        samples: usize,
    }
    impl Output {
        pub fn open(device: AndroidApp, stop: Arc<AtomicBool>) -> Result<Self, String> {
            let id = crate::saf::start_speech(&device)?;
            if id == 0 {
                return Err("无法启动播放设备".into());
            }
            Ok(Self {
                device,
                id,
                stop,
                samples: 0,
            })
        }
        pub fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
            if !crate::saf::write_speech(&self.device, self.id, bytes)? {
                return Err("音频已停止".into());
            }
            self.samples += bytes.len() / 2;
            Ok(())
        }
        pub fn finish(self) -> Result<(), String> {
            let end = std::time::Instant::now() + Duration::from_secs(2);
            while !self.stop.load(Ordering::Acquire)
                && std::time::Instant::now() < end
                && crate::saf::speech_position(&self.device, self.id)? < self.samples as i32
            {
                std::thread::sleep(Duration::from_millis(15));
            }
            Ok(())
        }
    }
    impl Drop for Output {
        fn drop(&mut self) {
            let _ = crate::saf::stop_speech(&self.device, self.id);
        }
    }
}
