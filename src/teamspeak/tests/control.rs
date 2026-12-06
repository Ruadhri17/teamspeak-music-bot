use crate::teamspeak::AudioControl;

#[test]
fn skipped_streams_stay_sorted_and_go_below_the_kept_ones() {
    let mut control = AudioControl::default();
    control.skip(5);
    control.skip(3);
    control.skip(5);
    assert_eq!(control.skipped(), [3, 5]);
    control.forget_skipped(4);
    assert_eq!(control.skipped(), [5]);
    control.keep_from(5);
    assert_eq!(control.skipped(), [5]);
    control.keep_from(6);
    assert!(control.skipped().is_empty());
    assert_eq!(control.min_stream_id, 6);
}
