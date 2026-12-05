use crate::buf::StackBuf;
use std::fmt::Write;

#[test]
fn writes_until_capacity() {
    let mut b = StackBuf::<8>::new();
    assert!(b.is_empty());
    assert_eq!(b.capacity(), 8);
    write!(b, "abcd").unwrap();
    write!(b, "ef").unwrap();
    assert_eq!(b.as_str(), "abcdef");
    assert_eq!(b.len(), 6);
    assert!(!b.is_full());
    write!(b, "gh").unwrap();
    assert!(b.is_full());
    assert_eq!(b.as_str(), "abcdefgh");
}

#[test]
fn overflow_chunks_are_dropped_whole() {
    let mut b = StackBuf::<8>::new();
    write!(b, "abcd").unwrap();
    write!(b, "EFGHIJ").unwrap(); // does not fit; dropped entirely
    assert_eq!(b.as_str(), "abcd");
    assert_eq!(b.len(), 4);
    write!(b, "x").unwrap(); // still fits in the free space
    assert_eq!(b.as_str(), "abcdx");
}

#[test]
fn multi_byte_char_is_never_split() {
    let mut b = StackBuf::<4>::new();
    write!(b, "a").unwrap();
    write!(b, "€").unwrap(); // 3 bytes: fits exactly
    assert_eq!(b.as_str(), "a€");
    assert!(b.is_full());
    write!(b, "b").unwrap();
    assert_eq!(b.as_str(), "a€"); // chunk dropped, no partial byte
}

#[test]
fn clear_reuses_buffer() {
    let mut b = StackBuf::<4>::new();
    write!(b, "abcd").unwrap();
    b.clear();
    assert!(b.is_empty());
    write!(b, "z").unwrap();
    assert_eq!(b.as_str(), "z");
}

#[test]
fn as_str_is_always_valid_utf8() {
    let mut b = StackBuf::<32>::new();
    write!(b, "héllo → wörld").unwrap();
    assert_eq!(b.as_str(), "héllo → wörld");
    assert_eq!(b.len(), "héllo → wörld".len());
}

#[test]
fn default_and_zero_capacity() {
    let b = StackBuf::<8>::default();
    assert!(b.is_empty());
    let mut z = StackBuf::<0>::new();
    write!(z, "x").unwrap();
    assert!(z.is_empty());
    assert_eq!(z.as_str(), "");
}
