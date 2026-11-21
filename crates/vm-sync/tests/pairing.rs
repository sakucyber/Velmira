use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use vm_sync::{generate_keypair, pair, Channel, DeviceId, Frame, PairingCode, PairingError, Role};

const TIMEOUT: Duration = Duration::from_secs(5);

fn connection() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let a = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (b, _) = listener.accept().unwrap();
    (a, b)
}

struct Identity {
    private: [u8; 32],
    public: [u8; 32],
}

impl Identity {
    fn generate() -> Self {
        let keypair = generate_keypair().unwrap();
        Self {
            private: keypair.private.try_into().unwrap(),
            public: keypair.public.try_into().unwrap(),
        }
    }
}

#[test]
fn enrolls_actual_noise_keys_and_the_keys_can_pin_a_future_session() {
    let a = Identity::generate();
    let b = Identity::generate();
    let (stream_a, stream_b) = connection();
    let a_code = PairingCode::generate().unwrap();
    let b_code = PairingCode::parse(a_code.digits()).unwrap();
    let (a_peer, b_peer) = std::thread::scope(|scope| {
        let worker = scope.spawn(|| pair(stream_b, Role::Responder, &b.private, b_code, TIMEOUT));
        let a_peer = pair(stream_a, Role::Initiator, &a.private, a_code, TIMEOUT).unwrap();
        (a_peer, worker.join().unwrap().unwrap())
    });
    assert_eq!(a_peer.public_key, b.public);
    assert_eq!(b_peer.public_key, a.public);
    assert_eq!(a_peer.device_id, DeviceId::from_public_key(&b.public));
    assert_eq!(b_peer.device_id, DeviceId::from_public_key(&a.public));

    let (stream_a, stream_b) = connection();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let mut channel =
                Channel::connect(stream_b, Role::Responder, &b.private, &b_peer.public_key)
                    .unwrap();
            assert_eq!(channel.receive().unwrap(), Frame::Bye);
        });
        let mut channel =
            Channel::connect(stream_a, Role::Initiator, &a.private, &a_peer.public_key).unwrap();
        channel.send(&Frame::Bye).unwrap();
        worker.join().unwrap();
    });
}

#[test]
fn different_codes_are_rejected_by_both_peers() {
    let a = Identity::generate();
    let b = Identity::generate();
    let (stream_a, stream_b) = connection();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            pair(
                stream_b,
                Role::Responder,
                &b.private,
                PairingCode::parse("000001").unwrap(),
                TIMEOUT,
            )
        });
        let client = pair(
            stream_a,
            Role::Initiator,
            &a.private,
            PairingCode::parse("000002").unwrap(),
            TIMEOUT,
        );
        assert!(matches!(client, Err(PairingError::Io(error))
            if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset)));
        assert!(matches!(
            worker.join().unwrap(),
            Err(PairingError::Authentication)
        ));
    });
}

#[test]
fn truncated_pake_message_is_rejected() {
    let a = Identity::generate();
    let (mut stream_a, stream_b) = connection();
    stream_a.write_all(b"Ashort").unwrap();
    drop(stream_a);
    assert!(matches!(
        pair(stream_b, Role::Responder, &a.private, PairingCode::parse("000001").unwrap(), TIMEOUT),
        Err(PairingError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof
    ));
}

#[test]
fn rejects_an_edwards_identity_as_a_pake_message() {
    let a = Identity::generate();
    let (mut stream_a, stream_b) = connection();
    let mut message = [0; 33];
    message[0] = b'A';
    message[1] = 1;
    stream_a.write_all(&message).unwrap();
    assert!(matches!(
        pair(
            stream_b,
            Role::Responder,
            &a.private,
            PairingCode::parse("000001").unwrap(),
            TIMEOUT
        ),
        Err(PairingError::Pake)
    ));
}

#[test]
fn missing_bytes_do_not_hold_a_pairing_connection_indefinitely() {
    let a = Identity::generate();
    let (mut stream_a, stream_b) = connection();
    stream_a.write_all(b"A").unwrap();
    let start = Instant::now();
    assert!(matches!(
        pair(stream_b, Role::Responder, &a.private, PairingCode::parse("000001").unwrap(), Duration::from_millis(60)),
        Err(PairingError::Io(error)) if matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)
    ));
    assert!(start.elapsed() < TIMEOUT);
}

#[test]
fn reads_only_a_bounded_noise_record() {
    let a = Identity::generate();
    let (mut stream_a, stream_b) = connection();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            pair(
                stream_b,
                Role::Responder,
                &a.private,
                PairingCode::parse("001234").unwrap(),
                TIMEOUT,
            )
        });
        let state = spake2::Spake2::<spake2::Ed25519Group>::start_a(
            &spake2::Password::new(b"001234"),
            &spake2::Identity::new(b"Velmira pairing initiator v1"),
            &spake2::Identity::new(b"Velmira pairing responder v1"),
        );
        stream_a.write_all(&state.1).unwrap();
        let mut message = [0; 33];
        stream_a.read_exact(&mut message).unwrap();
        stream_a.write_all(&u16::MAX.to_be_bytes()).unwrap();
        assert!(
            matches!(worker.join().unwrap(), Err(PairingError::Io(error))
            if error.kind() == io::ErrorKind::InvalidData)
        );
    });
}

#[test]
fn pairing_code_rejects_bad_input_and_debug_redacts_secret() {
    for invalid in ["12345", "1234567", "12345x", " 23456", "１２３４５６"] {
        assert!(matches!(
            PairingCode::parse(invalid),
            Err(PairingError::InvalidCode)
        ));
    }
    let leading = PairingCode::parse("001234").unwrap();
    assert_eq!(leading.digits(), "001234");
    assert!(!format!("{leading:?}").contains("001234"));
}
