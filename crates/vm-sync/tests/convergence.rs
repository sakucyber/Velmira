use vm_core::Loc;
use vm_sync::{
    Annotation, AnnotationColor, AnnotationKey, BookmarkKey, Change, Clock, DeviceId, OpId,
    Operation, OperationLog, SyncError,
};

fn operation(device: u8, sequence: u64, wall_ms: u64, change: Change) -> Operation {
    Operation {
        id: OpId {
            device: DeviceId([device; 16]),
            sequence,
        },
        clock: Clock {
            wall_ms,
            counter: 0,
        },
        change,
    }
}

fn loc(chapter: u32, off: u32) -> Loc {
    Loc {
        chapter,
        para: 0,
        off,
    }
}

fn progress(chapter: u32, off: u32) -> Change {
    Change::Progress {
        book: "novel".into(),
        loc: loc(chapter, off),
    }
}

fn annotation(parents: &[OpId], note: Option<&str>) -> Change {
    Change::Annotation {
        key: AnnotationKey {
            book: "novel".into(),
            annotation: "note-1".into(),
        },
        parents: parents.to_vec(),
        value: note.map(|note| Annotation {
            start: loc(3, 3),
            end_off: 5,
            text: "文字".into(),
            note: Some(note.into()),
            color: AnnotationColor::Yellow,
        }),
    }
}

#[test]
fn frontier_never_skips_missing_entries_and_duplicate_delivery_is_safe() {
    let one = operation(1, 1, 1, progress(2, 0));
    let two = operation(1, 2, 2, progress(2, 9));
    let three = operation(1, 3, 3, progress(3, 0));
    let mut receiver = OperationLog::default();
    receiver.insert(two.clone()).unwrap();
    receiver.insert(three.clone()).unwrap();
    assert_eq!(receiver.frontier()[0].through, 0);

    let mut sender = OperationLog::default();
    sender.extend([three.clone(), one, two]).unwrap();
    let frontier = receiver.frontier();
    let received = sender
        .missing_after(&frontier)
        .unwrap()
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(received.len(), 3);
    assert_eq!(receiver.extend(received).unwrap(), 1);
    assert_eq!(receiver.frontier()[0].through, 3);
    assert!(sender
        .missing_after(&receiver.frontier())
        .unwrap()
        .next()
        .is_none());
    assert!(!receiver.insert(three).unwrap());
    assert_eq!(receiver.digest(), sender.digest());
}

#[test]
fn malformed_batch_does_not_partially_extend_the_log() {
    let original = operation(1, 1, 1, progress(2, 0));
    let mut replica = OperationLog::default();
    replica.insert(original.clone()).unwrap();
    let next = operation(1, 2, 2, progress(2, 9));
    let collision = Operation {
        change: progress(7, 0),
        ..original
    };
    let digest = replica.digest();
    assert_eq!(
        replica.extend([next, collision]),
        Err(SyncError::OperationCollision)
    );
    assert_eq!(replica.digest(), digest);
    assert_eq!(replica.frontier()[0].through, 1);
}

#[test]
fn progress_prefers_further_nearby_locations_but_respects_later_rewinds() {
    let mut replica = OperationLog::default();
    let advanced = operation(1, 1, 100, progress(2, 20));
    let nearby = operation(2, 1, 120, progress(2, 10));
    replica.extend([advanced, nearby]).unwrap();
    assert_eq!(replica.reading_state().progress["novel"], loc(2, 20));

    let rewind = operation(2, 2, 10_000, progress(2, 3));
    replica.insert(rewind).unwrap();
    assert_eq!(replica.reading_state().progress["novel"], loc(2, 3));

    replica
        .insert(operation(1, 2, 10_001, progress(3, 0)))
        .unwrap();
    assert_eq!(replica.reading_state().progress["novel"], loc(3, 0));
}

#[test]
fn bookmark_deletion_and_annotation_conflicts_converge_in_any_order() {
    let key = BookmarkKey {
        book: "novel".into(),
        loc: loc(3, 4),
    };
    let second_key = BookmarkKey {
        loc: loc(3, 5),
        ..key.clone()
    };
    let add = |key: &BookmarkKey, label: &str| Change::AddBookmark {
        key: key.clone(),
        label: Some(label.into()),
    };
    let initial = operation(1, 1, 1, annotation(&[], Some("original")));
    let edit = operation(1, 2, 4, annotation(&[initial.id], Some("device one")));
    let delete = operation(2, 1, 5, annotation(&[initial.id], None));
    let journal = [
        initial,
        edit.clone(),
        delete.clone(),
        operation(1, 3, 6, add(&key, "removed")),
        operation(2, 2, 7, Change::RemoveBookmark { key: key.clone() }),
        operation(3, 1, 10, add(&key, "replacement")),
        operation(2, 3, 11, add(&key, "later duplicate")),
        operation(1, 4, 12, add(&second_key, "same paragraph")),
    ];

    let mut expected = OperationLog::default();
    expected.extend(journal.clone()).unwrap();
    let state = expected.reading_state();
    let annotation_key = state.annotations.keys().next().unwrap();
    assert_eq!(state.bookmarks[&key].as_deref(), Some("replacement"));
    assert_eq!(
        state.bookmarks[&second_key].as_deref(),
        Some("same paragraph")
    );
    assert_eq!(state.annotations[annotation_key].current.version, delete.id);
    assert_eq!(state.annotations[annotation_key].current.value, None);
    assert_eq!(
        state.annotations[annotation_key].conflicts[0].version,
        edit.id
    );

    // Materialize from 100 different schedules with duplicate delivery.
    let mut random = 1_u64;
    for _ in 0..100 {
        let mut sequence: Vec<_> = (0..journal.len()).collect();
        for index in (1..sequence.len()).rev() {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            sequence.swap(index, random as usize % (index + 1));
        }
        let mut peer = OperationLog::default();
        for index in sequence {
            assert!(peer.insert(journal[index].clone()).unwrap());
            assert!(!peer.insert(journal[index].clone()).unwrap());
        }
        assert_eq!(peer.digest(), expected.digest());
        assert_eq!(peer.frontier(), expected.frontier());
        assert_eq!(peer.reading_state(), state);
    }

    expected
        .insert(operation(
            3,
            2,
            15,
            annotation(&[edit.id, delete.id], Some("resolved")),
        ))
        .unwrap();
    let state = expected.reading_state();
    assert!(state.annotations[annotation_key].conflicts.is_empty());
    assert_eq!(
        state.annotations[annotation_key]
            .current
            .value
            .as_ref()
            .unwrap()
            .note
            .as_deref(),
        Some("resolved")
    );
}

#[test]
fn clocks_advance_monotonically_after_backward_and_remote_time_changes() {
    let mut clock = Clock::default();
    assert_eq!(
        clock.tick(100, None).unwrap(),
        Clock {
            wall_ms: 100,
            counter: 0
        }
    );
    assert_eq!(
        clock.tick(5, None).unwrap(),
        Clock {
            wall_ms: 100,
            counter: 1
        }
    );
    assert_eq!(
        clock
            .tick(
                5,
                Some(Clock {
                    wall_ms: 300,
                    counter: 2
                })
            )
            .unwrap(),
        Clock {
            wall_ms: 300,
            counter: 3
        }
    );
}
