use vm_core::Loc;
use vm_sync::{
    next_batch, read_frame, write_frame, Annotation, AnnotationColor, AnnotationKey, Change, Clock,
    Cursor, DeviceId, Frame, OpId, Operation, ProtocolError, MAX_BATCH_OPS, MAX_FRAME_BYTES,
    PROTOCOL_VERSION,
};

#[test]
fn can_read_consecutive_frames_from_one_stream() {
    let mut stream = Vec::new();
    let index = [7; 16];
    let frames = [
        Frame::Hello {
            device: DeviceId(index),
            name: "设备 1".into(),
        },
        Frame::Frontier {
            received: vec![Cursor {
                device: DeviceId(index),
                through: 2,
            }],
        },
        Frame::Operations {
            operations: vec![],
            more: false,
        },
        Frame::Bye,
    ];
    for frame in &frames {
        write_frame(&mut stream, frame).unwrap();
    }
    let mut stream = stream.as_slice();
    for frame in frames {
        assert_eq!(read_frame(&mut stream).unwrap(), frame);
    }
    assert!(stream.is_empty());
}

#[test]
fn oversized_unknown_version_and_trailing_bytes_are_rejected() {
    let size = (MAX_FRAME_BYTES as u32 + 1).to_be_bytes();
    assert!(matches!(read_frame(&size[..]), Err(ProtocolError::Size)));

    let mut stream = Vec::new();
    write_frame(&mut stream, &Frame::Bye).unwrap();
    let unsupported = PROTOCOL_VERSION + 1;
    let mut unknown_version = stream.clone();
    unknown_version[4..6].copy_from_slice(&unsupported.to_be_bytes());
    assert!(
        matches!(read_frame(&unknown_version[..]), Err(ProtocolError::Version(v)) if v == unsupported)
    );

    stream.push(0);
    let size = (stream.len() as u32 - 4).to_be_bytes();
    stream[..4].copy_from_slice(&size);
    assert!(matches!(
        read_frame(&stream[..]),
        Err(ProtocolError::Encoding)
    ));
}

#[test]
fn frame_batch_limits_keep_many_large_annotations_under_the_wire_budget() {
    let operations = (1..=(MAX_BATCH_OPS as u64 + 1))
        .map(|sequence| Operation {
            id: OpId {
                device: DeviceId([1; 16]),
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
                parents: vec![],
                value: Some(Annotation {
                    start: Loc::default(),
                    end_off: 16 * 1024,
                    text: "a".repeat(16 * 1024),
                    note: Some("b".repeat(16 * 1024)),
                    color: AnnotationColor::Pink,
                }),
            },
        })
        .collect::<Vec<_>>();

    let mut stream = Vec::new();
    assert!(matches!(
        write_frame(
            &mut stream,
            &Frame::Operations {
                operations: operations[..MAX_BATCH_OPS].to_vec(),
                more: true
            }
        ),
        Err(ProtocolError::Size)
    ));
    assert!(stream.is_empty());

    let mut remaining = operations.iter().peekable();
    let mut count = 0;
    loop {
        let frame = next_batch(&mut remaining).unwrap();
        let Frame::Operations { operations, more } = &frame else {
            unreachable!()
        };
        assert!(!operations.is_empty());
        count += operations.len();
        stream.clear();
        write_frame(&mut stream, &frame).unwrap();
        assert!(stream.len() <= MAX_FRAME_BYTES + 4);
        assert_eq!(read_frame(stream.as_slice()).unwrap(), frame);
        if !more {
            break;
        }
    }
    assert_eq!(count, operations.len());
}
