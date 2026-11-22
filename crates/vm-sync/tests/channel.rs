use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use vm_core::Loc;
use vm_sync::{
    exchange, generate_keypair, Annotation, AnnotationColor, AnnotationKey, Change, Channel,
    ChannelError, Clock, Cursor, DeviceId, ExchangeError, Frame, OpId, Operation, OperationLog,
    Role, TimedStream,
};

fn connect_pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    for stream in [&client, &server] {
        let timeout = Some(Duration::from_secs(5));
        stream.set_read_timeout(timeout).unwrap();
        stream.set_write_timeout(timeout).unwrap();
        stream.set_nodelay(true).unwrap();
    }
    (client, server)
}

#[test]
fn timed_stream_rejects_an_expired_deadline_before_reading_or_writing() {
    let (client, _server) = connect_pair();
    let mut stream = TimedStream::new(client, std::time::Instant::now(), Duration::from_secs(5));
    assert_eq!(
        stream.read(&mut [0; 1]).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert_eq!(
        stream.write(&[1]).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
}

struct Identity {
    private: [u8; 32],
    public: [u8; 32],
}

impl Identity {
    fn generate() -> Self {
        let key = generate_keypair().unwrap();
        Self {
            private: key.private.try_into().unwrap(),
            public: key.public.try_into().unwrap(),
        }
    }

    fn id(&self) -> DeviceId {
        DeviceId::from_public_key(&self.public)
    }
}

fn progress(device: DeviceId, sequence: u64) -> Operation {
    Operation {
        id: OpId { device, sequence },
        clock: Clock {
            wall_ms: sequence,
            counter: 0,
        },
        change: Change::Progress {
            book: "novel".into(),
            loc: Loc {
                chapter: 0,
                para: 0,
                off: sequence as u32,
            },
        },
    }
}

#[test]
fn journal_exchange_is_bidirectional_bounded_and_resumable() {
    let initiator = Identity::generate();
    let responder = Identity::generate();
    let init = initiator.id();
    let resp = responder.id();
    let mut init_log = OperationLog::default();
    let mut resp_log = OperationLog::default();
    init_log
        .extend((1..=1030).map(|seq| progress(init, seq)))
        .unwrap();
    resp_log.insert(progress(resp, 1)).unwrap();

    for (expected_sent, expected_received, expected_more) in
        [(1024, 1, true), (6, 0, false), (0, 0, false)]
    {
        let mut init_saved = Vec::new();
        let mut resp_saved = Vec::new();
        let (client, server) = connect_pair();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let mut channel = Channel::connect(
                    server,
                    Role::Responder,
                    &responder.private,
                    &initiator.public,
                )
                .unwrap();
                let report = exchange(&mut channel, resp, "Responder", &mut resp_log, |batch| {
                    resp_saved.extend_from_slice(batch);
                    Ok(())
                })
                .unwrap();
                assert_eq!(report.sent, expected_received);
                assert_eq!(report.inserted, expected_sent);
                assert_eq!(report.more, expected_more);
            });
            let mut channel = Channel::connect(
                client,
                Role::Initiator,
                &initiator.private,
                &responder.public,
            )
            .unwrap();
            let report = exchange(&mut channel, init, "Initiator", &mut init_log, |batch| {
                init_saved.extend_from_slice(batch);
                Ok(())
            })
            .unwrap();
            assert_eq!(report.sent, expected_sent);
            assert_eq!(report.inserted, expected_received);
            assert_eq!(report.more, expected_more);
            worker.join().unwrap();
        });
        assert_eq!(init_saved.len(), expected_received);
        assert_eq!(resp_saved.len(), expected_sent);
    }
    assert_eq!(init_log.digest(), resp_log.digest());
    assert_eq!(init_log.reading_state(), resp_log.reading_state());
}

#[test]
fn a_failed_persistence_callback_leaves_the_frontier_unchanged() {
    let initiator = Identity::generate();
    let responder = Identity::generate();
    let init = initiator.id();
    let resp = responder.id();
    let mut resp_log = OperationLog::default();
    let (client, server) = connect_pair();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let mut channel = Channel::connect(
                server,
                Role::Responder,
                &responder.private,
                &initiator.public,
            )
            .unwrap();
            assert!(matches!(
                exchange(&mut channel, resp, "Responder", &mut resp_log, |_| {
                    Err(io::Error::other("persistence failed"))
                }),
                Err(ExchangeError::Persist(_))
            ));
        });
        let mut channel = Channel::connect(
            client,
            Role::Initiator,
            &initiator.private,
            &responder.public,
        )
        .unwrap();
        let mut log = OperationLog::default();
        log.insert(progress(init, 1)).unwrap();
        assert!(exchange(&mut channel, init, "Initiator", &mut log, |_| Ok(())).is_err());
        worker.join().unwrap();
    });
    assert!(resp_log.frontier().is_empty());
    assert!(resp_log.is_empty());
}

#[test]
fn exchange_rejects_an_operation_from_a_third_device() {
    let initiator = Identity::generate();
    let responder = Identity::generate();
    let init = initiator.id();
    let resp = responder.id();
    let (client, server) = connect_pair();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let mut channel = Channel::connect(
                server,
                Role::Responder,
                &responder.private,
                &initiator.public,
            )
            .unwrap();
            let mut log = OperationLog::default();
            assert!(matches!(
                exchange(&mut channel, resp, "Responder", &mut log, |_| panic!(
                    "must not persist"
                )),
                Err(ExchangeError::RelayedOperation)
            ));
            assert!(log.is_empty());
        });
        let mut channel = Channel::connect(
            client,
            Role::Initiator,
            &initiator.private,
            &responder.public,
        )
        .unwrap();
        channel
            .send(&Frame::Hello {
                device: init,
                name: "Initiator".into(),
            })
            .unwrap();
        assert!(matches!(channel.receive().unwrap(), Frame::Hello { .. }));
        channel
            .send(&Frame::Frontier {
                received: vec![Cursor {
                    device: resp,
                    through: 0,
                }],
            })
            .unwrap();
        assert!(matches!(channel.receive().unwrap(), Frame::Frontier { .. }));
        channel
            .send(&Frame::Operations {
                operations: vec![progress(DeviceId([9; 16]), 1)],
                more: false,
            })
            .unwrap();
        worker.join().unwrap();
    });
}

#[test]
fn peer_pins_are_authenticated_and_large_frames_use_multiple_noise_records() {
    let (client, server) = connect_pair();
    let client_key = generate_keypair().unwrap();
    let server_key = generate_keypair().unwrap();
    let client_public: [u8; 32] = client_key.public.try_into().unwrap();
    let server_public: [u8; 32] = server_key.public.try_into().unwrap();
    let worker = std::thread::spawn(move || {
        let mut channel = Channel::connect(
            server,
            Role::Responder,
            server_key.private.as_slice().try_into().unwrap(),
            &client_public,
        )
        .unwrap();
        assert_eq!(channel.peer(), DeviceId::from_public_key(&client_public));
        let frame = channel.receive().unwrap();
        channel.send(&frame).unwrap();
    });

    let mut channel = Channel::connect(
        client,
        Role::Initiator,
        client_key.private.as_slice().try_into().unwrap(),
        &server_public,
    )
    .unwrap();
    assert_eq!(channel.peer(), DeviceId::from_public_key(&server_public));
    let operations = (1..=8)
        .map(|sequence| Operation {
            id: OpId {
                device: DeviceId::from_public_key(&client_public),
                sequence,
            },
            clock: Clock {
                wall_ms: sequence,
                counter: 0,
            },
            change: Change::Annotation {
                key: AnnotationKey {
                    book: "book".into(),
                    annotation: sequence.to_string(),
                },
                parents: Vec::new(),
                value: Some(Annotation {
                    start: Loc::default(),
                    end_off: 16 * 1024,
                    text: "a".repeat(16 * 1024),
                    note: Some("b".repeat(16 * 1024)),
                    color: AnnotationColor::Green,
                }),
            },
        })
        .collect();
    let frame = Frame::Operations {
        operations,
        more: false,
    };
    channel.send(&frame).unwrap();
    assert_eq!(channel.receive().unwrap(), frame);
    worker.join().unwrap();
}

#[test]
fn mismatched_responder_pin_fails_before_the_initiator_reveals_its_key() {
    let (client, server) = connect_pair();
    let client_key = generate_keypair().unwrap();
    let server_key = generate_keypair().unwrap();
    let client_public: [u8; 32] = client_key.public.try_into().unwrap();
    let wrong_pin: [u8; 32] = generate_keypair().unwrap().public.try_into().unwrap();
    let worker = std::thread::spawn(move || {
        assert!(matches!(
            Channel::connect(server, Role::Responder, server_key.private.as_slice().try_into().unwrap(), &client_public),
            Err(ChannelError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof
        ));
    });
    assert!(matches!(
        Channel::connect(
            client,
            Role::Initiator,
            client_key.private.as_slice().try_into().unwrap(),
            &wrong_pin
        ),
        Err(ChannelError::Identity)
    ));
    worker.join().unwrap();
}

#[test]
fn responder_rejects_an_untrusted_initiator() {
    let (client, server) = connect_pair();
    let client_key = generate_keypair().unwrap();
    let server_key = generate_keypair().unwrap();
    let server_public: [u8; 32] = server_key.public.try_into().unwrap();
    let wrong_pin: [u8; 32] = generate_keypair().unwrap().public.try_into().unwrap();
    let worker = std::thread::spawn(move || {
        assert!(matches!(
            Channel::connect(
                server,
                Role::Responder,
                server_key.private.as_slice().try_into().unwrap(),
                &wrong_pin
            ),
            Err(ChannelError::Identity)
        ));
    });
    let mut channel = Channel::connect(
        client,
        Role::Initiator,
        client_key.private.as_slice().try_into().unwrap(),
        &server_public,
    )
    .unwrap();
    assert!(channel.receive().is_err());
    worker.join().unwrap();
}

#[test]
fn rejects_a_low_order_noise_ephemeral_key() {
    let (mut client, server) = connect_pair();
    let local = Identity::generate();
    let peer = Identity::generate();
    client.write_all(&32_u16.to_be_bytes()).unwrap();
    client.write_all(&[0; 32]).unwrap();
    assert!(matches!(
        Channel::connect(server, Role::Responder, &local.private, &peer.public),
        Err(ChannelError::Noise(snow::Error::Dh))
    ));
}

#[test]
fn a_changed_ciphertext_is_rejected() {
    let (client, server) = connect_pair();
    let client_key = generate_keypair().unwrap();
    let server_key = generate_keypair().unwrap();
    let client_public: [u8; 32] = client_key.public.try_into().unwrap();
    let server_public: [u8; 32] = server_key.public.try_into().unwrap();
    let worker = std::thread::spawn(move || {
        let mut channel = Channel::connect(
            server,
            Role::Responder,
            server_key.private.as_slice().try_into().unwrap(),
            &client_public,
        )
        .unwrap();
        assert!(channel.receive().is_err());
    });
    let corrupted = CorruptTransport {
        stream: client,
        records: 0,
    };
    let mut channel = Channel::connect(
        corrupted,
        Role::Initiator,
        client_key.private.as_slice().try_into().unwrap(),
        &server_public,
    )
    .unwrap();
    let _ = channel.send(&Frame::Bye);
    worker.join().unwrap();
}

struct CorruptTransport {
    stream: TcpStream,
    records: usize,
}

impl Read for CorruptTransport {
    fn read(&mut self, destination: &mut [u8]) -> io::Result<usize> {
        self.stream.read(destination)
    }
}

impl Write for CorruptTransport {
    fn write(&mut self, source: &[u8]) -> io::Result<usize> {
        // Two handshake records consist of two writes each, for the length
        // and payload. Alter the first encrypted application payload.
        self.records += 1;
        if self.records == 6 {
            let mut changed = source.to_vec();
            changed[0] ^= 1;
            self.stream.write_all(&changed)?;
        } else {
            self.stream.write_all(source)?;
        }
        Ok(source.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}
