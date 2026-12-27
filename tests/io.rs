#![cfg(feature = "std")]

use libringbuf::RingBuf;
use std::io::{BufRead, IoSlice, IoSliceMut, Read, Write};

#[test]
fn empty_reads_and_zero_length_io_do_not_consume_data() {
    let mut b = RingBuf::<u8>::new();
    assert_eq!(b.read(&mut [0; 8]).unwrap(), 0);
    assert!(b.fill_buf().unwrap().is_empty());
    b.consume(0);
    assert_eq!(b.write(&[]).unwrap(), 0);
    assert_eq!(b.capacity(), 0);

    b.write_all(b"abc").unwrap();
    assert_eq!(b.read(&mut []).unwrap(), 0);
    b.flush().unwrap();
    assert_eq!(b.fill_buf().unwrap(), b"abc");
}

#[test]
fn reads_consume_from_the_front_and_writes_append() {
    let mut b = RingBuf::new();
    write!(b, "id={}\nnext", 42).unwrap();
    let mut line = String::new();
    assert_eq!(b.read_line(&mut line).unwrap(), 6);
    assert_eq!(line, "id=42\n");
    b.write_all(b"!").unwrap();
    let mut prefix = [0; 2];
    b.read_exact(&mut prefix).unwrap();
    assert_eq!(&prefix, b"ne");
    let mut dst = [0xAA; 5];
    assert_eq!(b.read(&mut dst).unwrap(), 3);
    assert_eq!(&dst, b"xt!\xaa\xaa");
    assert!(b.is_empty());
}

#[test]
fn buffered_reads_see_wrapped_data_as_one_slice() {
    let mut b = RingBuf::with_capacity(8);
    let cap = b.capacity();
    b.resize(cap, b'a');
    b.consume(cap - 2);
    b.write_all(b"b\ncd").unwrap();
    assert_eq!(b.fill_buf().unwrap(), b"aab\ncd");
    b.consume(4);
    assert_eq!(b.fill_buf().unwrap(), b"cd");
    let mut rest = Vec::new();
    assert_eq!(b.read_to_end(&mut rest).unwrap(), 2);
    assert_eq!(rest, b"cd");
    assert!(b.is_empty());
}

#[test]
fn vectored_io_preserves_order_across_growth_and_short_reads() {
    let mut b = RingBuf::with_capacity(4);
    let cap = b.capacity();
    b.resize(cap, 0);
    let parts = [IoSlice::new(b"ab"), IoSlice::new(b""), IoSlice::new(b"cde")];
    assert_eq!(b.write_vectored(&parts).unwrap(), 5);
    assert!(b[..cap].iter().all(|&x| x == 0));
    b.consume(cap);

    let mut first = [0; 2];
    let mut last = [0; 5];
    let mut dst = [
        IoSliceMut::new(&mut first),
        IoSliceMut::new(&mut []),
        IoSliceMut::new(&mut last),
    ];
    assert_eq!(b.read_vectored(&mut dst).unwrap(), 5);
    assert_eq!(&first, b"ab");
    assert_eq!(&last, b"cde\0\0");
    assert!(b.is_empty());
}
