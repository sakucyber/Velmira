//! Deterministic HTTP responses only. No model, API account or audio device.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
};
use vm_ai::{route::Strategy, service::Connection};

const EXCERPT: &str = "小舟望着云港的潮水，轻声说：“开船吧。”\n林叔提着灯，从码头走来：“等等我！”";

fn handle_requests(listener: TcpListener, limit: usize) -> Vec<String> {
    let mut voices = Vec::new();
    listener.set_nonblocking(true).unwrap();
    let started = Instant::now();
    for _ in 0..limit {
        let mut stream = loop {
            if let Ok((stream, _)) = listener.accept() {
                break stream;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "request missing"
            );
            thread::sleep(Duration::from_millis(5));
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut input = BufReader::new(&mut stream);
        let mut request = String::new();
        input.read_line(&mut request).unwrap();
        let mut length = 0;
        for line in input.by_ref().lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            if let Some((key, n)) = line.split_once(':') {
                if key.eq_ignore_ascii_case("Content-Length") {
                    length = n.trim().parse().unwrap();
                }
            }
        }
        let mut raw = vec![0; length];
        input.read_exact(&mut raw).unwrap();
        let data: Value = serde_json::from_slice(&raw).unwrap();
        let (mime, output) = match request.split_whitespace().nth(1).unwrap() {
            "/v1/chat/completions" => {
                assert!(data.to_string().contains("小舟"));
                let result = if data.to_string().contains("visual_continuity") {
                    json!({"title":"云港的渡船","visual_continuity":"清晨的渡口",
                        "scenes":[{"title":"出发","source_quote":"小舟望着云港的潮水","narration":"开船吧。","image_description":"女孩抬头望向远处","duration_secs":4},
                        {"title":"赶船","source_quote":"林叔提着灯","narration":"等等我！","image_description":"老人沿着栈道赶来","duration_secs":4}]})
                } else if data.to_string().contains("aliases") {
                    json!({"cards":[
                        {"name":"云港","kind":"place","description":"临海的港口","quote":"云港的潮水"},
                        {"name":"小舟","kind":"person","description":"语气轻柔","quote":"小舟望着云港","tone":"warm"},
                        {"name":"林叔","kind":"person","description":"提灯赶船","quote":"林叔提着灯","tone":"deep"}],
                        "dialogue":[{"speaker":"小舟","text":"开船吧。"},{"speaker":"林叔","text":"等等我！"}]})
                } else {
                    json!({"panels":[{"visual":"岸边","source_quote":"小舟望着云港"},{"visual":"赶船","source_quote":"林叔提着灯"}]})
                };
                (
                    "application/json",
                    json!({"choices":[{"message":{"content":result.to_string()}}]})
                        .to_string()
                        .into_bytes(),
                )
            }
            "/v1/images/generations" => {
                assert_eq!(data["model"], "image");
                let bytes = include_bytes!("../../../../crates/vm-media/tests/fixtures/page.jpg");
                (
                    "application/json",
                    json!({"data":[{"b64_json":STANDARD.encode(bytes)}]})
                        .to_string()
                        .into_bytes(),
                )
            }
            "/v1/audio/speech" => {
                assert_eq!(data["response_format"], "pcm");
                voices.push(data["voice"].as_str().unwrap().to_owned());
                ("audio/pcm", vec![0; 9600])
            }
            _ => panic!("unexpected request"),
        };
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",output.len()).unwrap();
        stream.write_all(&output).unwrap();
    }
    voices
}

fn fixture(requests: usize) -> (Arc<ComicService>, String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let service = ComicService::new(
        vec![Connection {
            endpoint: endpoint.clone(),
            key: "fixture".into(),
            text_model: "text".into(),
            image_model: "image".into(),
            rpm: 0,
            concurrency: 1,
        }],
        Strategy::Ordered,
    )
    .unwrap();
    (
        Arc::new(service),
        endpoint,
        thread::spawn(move || handle_requests(listener, requests)),
    )
}

#[test]
fn generates_preview_and_replays_recordings_with_the_character_voices() {
    let (service, endpoint, worker) = fixture(6);
    let temp = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut studio = Adaptation::new(temp.path());
    let config = json!({"approved":true,"analyze":true,"narrate":true,"endpoint":endpoint});
    std::fs::write(temp.path().join("reading-cloud.json"), config.to_string()).unwrap();
    let mut cloud = Insights::new(temp.path());
    cloud.audio.silent_test_output = true;
    assert!(cloud.authorized() && cloud.auto_voice());
    studio.open(Mode::Short, "fixture-book");
    studio.count = 2;
    studio.generate(&ctx, service, EXCERPT.into(), &mut cloud);
    let start = Instant::now();
    while studio.busy() || cloud.audio.busy() {
        cloud.audio.poll();
        studio.poll(&ctx, &mut cloud);
        assert!(!studio.failed, "{}", studio.status);
        assert!(cloud.audio.error.is_none(), "{:?}", cloud.audio.error);
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "{}",
            studio.status
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(worker.join().unwrap(), ["coral", "onyx"]);
    let episode = studio.episode.as_ref().unwrap();
    assert!(episode.complete());
    for n in 0..2 {
        assert_eq!(
            recording(episode.files.path(), n).metadata().unwrap().len(),
            9600
        );
    }
    // The HTTP listener has closed. Playback must use only saved audio.
    studio.play(&ctx, &mut cloud, 0);
    while studio.start.is_some() {
        studio.start = Some(Instant::now() - Duration::from_secs(6));
        cloud.audio.poll();
        studio.poll(&ctx, &mut cloud);
        assert!(start.elapsed() < Duration::from_secs(14));
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(studio.current, 1);
    assert!(cloud.audio.error.is_none());
    studio.open(Mode::Motion, "fixture-book");
    assert!(studio.episode.is_none());
}
