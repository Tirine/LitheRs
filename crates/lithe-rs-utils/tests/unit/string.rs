use crate::string::HybridString;

#[test]
fn inline_stays_on_stack_up_to_capacity() {
    let mut s = HybridString::<16>::new();
    assert!(s.is_empty());
    assert_eq!(s.capacity(), 16);
    assert!(s.is_inline());
    s.push_str("hi");
    assert_eq!(s.as_str(), "hi");
    s.push_str(" there");
    assert_eq!(s.as_str(), "hi there");
    assert_eq!(s.len(), 8);
    assert!(s.is_inline());
}

#[test]
fn spills_when_content_exceeds_capacity() {
    let mut s = HybridString::<8>::new();
    s.push_str("01234567");
    assert!(s.is_inline());
    s.push_str("!");
    assert!(s.is_heap());
    assert_eq!(s.as_str(), "01234567!");
    assert_eq!(s.len(), 9);
    assert_eq!(s.capacity(), 8);
}

#[test]
fn push_str_after_spill_keeps_heap_storage() {
    let mut s = HybridString::<4>::new();
    s.push_str("abcd");
    s.push_str("ef");
    assert!(s.is_heap());
    s.push_str("ghij");
    assert_eq!(s.as_str(), "abcdefghij");
}

#[test]
fn from_str_inline_and_heap() {
    let inline = HybridString::<8>::from("abc");
    assert!(inline.is_inline());
    assert_eq!(inline.as_str(), "abc");
    let heap = HybridString::<4>::from("abcde");
    assert!(heap.is_heap());
    assert_eq!(heap.as_str(), "abcde");
}

#[test]
fn from_string_move_keeps_content() {
    let s = HybridString::<8>::from(String::from("hello"));
    assert!(s.is_inline());
    assert_eq!(s.as_str(), "hello");
    let heap = HybridString::<4>::from(String::from("hello world"));
    assert!(heap.is_heap());
    assert_eq!(heap.as_str(), "hello world");
}

#[test]
fn into_string_roundtrips_inline_and_heap() {
    let inline = HybridString::<8>::from("abc");
    assert_eq!(inline.into_string(), "abc");
    let heap = HybridString::<4>::from("abcde");
    assert_eq!(heap.into_string(), "abcde");
}

#[test]
fn clear_resets_to_inline() {
    let mut s = HybridString::<4>::new();
    s.push_str("abcdef");
    assert!(s.is_heap());
    s.clear();
    assert!(s.is_inline());
    assert!(s.is_empty());
    s.push_str("z");
    assert_eq!(s.as_str(), "z");
}

#[test]
fn multi_byte_char_crossing_capacity_spills_whole() {
    let mut s = HybridString::<3>::new();
    s.push_str("a");
    s.push_str("€"); // 3 bytes; would overflow an inline len of 3+1
    assert_eq!(s.as_str(), "a€");
    assert!(s.is_heap());
}

#[test]
fn utf8_content_stays_valid_after_operations() {
    let mut s = HybridString::<32>::new();
    s.push_str("héllo → wörld");
    assert!(s.is_inline());
    assert_eq!(s.len(), "héllo → wörld".len());
    assert_eq!(s.as_str(), "héllo → wörld");
}

#[test]
fn zero_capacity_is_heap_only() {
    let mut s = HybridString::<0>::new();
    assert!(s.is_heap());
    s.push_str("x");
    assert_eq!(s.as_str(), "x");
    assert_eq!(s.capacity(), 0);
}

#[test]
fn default_is_empty_inline() {
    let s: HybridString<8> = Default::default();
    assert!(s.is_empty());
    assert!(s.is_inline());
}

#[test]
fn display_and_debug_render_content() {
    let s = HybridString::<16>::from("hi");
    assert_eq!(format!("{s}"), "hi");
    assert_eq!(format!("{s:?}"), "\"hi\"");
}

#[test]
fn partial_eq_with_str_and_string() {
    let s = HybridString::<8>::from("abc");
    assert_eq!(s, "abc");
    assert_eq!(s, String::from("abc"));
    assert_ne!(s, "abd");
    assert_eq!("abc", s);
}
