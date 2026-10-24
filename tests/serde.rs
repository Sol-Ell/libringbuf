#![cfg(feature = "serde")]

use libringbuf::RingBuf;

#[test]
fn json_round_trips_u8_and_structs() {
    let mut b = RingBuf::<u8>::new();
    b.extend_from_slice(&[1, 2, 3]);
    let json = serde_json::to_string(&b).unwrap();
    assert_eq!(json, "[1,2,3]");
    let back: RingBuf<u8> = serde_json::from_str(&json).unwrap();
    assert_eq!(back.as_slice(), &[1, 2, 3]);

    let z: RingBuf<()> = serde_json::from_str("[]").unwrap();
    assert!(z.is_empty());
    assert_eq!(serde_json::to_string(&z).unwrap(), "[]");
}

#[test]
fn deserialization_maps_input_errors_to_the_error_type() {
    let err = serde_json::from_str::<RingBuf<u8>>("[1, \"x\"]").unwrap_err();
    assert!(!err.to_string().is_empty());
}
