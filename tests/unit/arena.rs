use crate::utils::arena::Arena;

#[test]
fn arena_basic_allocation() {
    let mut arena: Arena<i32, 64> = Arena::new();
    assert_eq!(arena.capacity(), 64);
    assert_eq!(arena.len(), 0);

    let r1 = arena.alloc(10).unwrap();
    assert_eq!(*r1, 10);
    *r1 = 15;
    assert_eq!(*r1, 15);

    let r2 = arena.alloc(20).unwrap();
    assert_eq!(*r2, 20);

    assert_eq!(arena.len(), 2);
}

#[test]
fn arena_reset() {
    let mut arena: Arena<String, 32> = Arena::new();
    let r = arena.alloc("hello".to_string()).unwrap();
    assert_eq!(r, "hello");

    arena.reset();
    assert_eq!(arena.len(), 0);

    let r2 = arena.alloc("world".to_string()).unwrap();
    assert_eq!(r2, "world");
}

#[test]
fn arena_out_of_capacity() {
    let mut arena: Arena<i32, 2> = Arena::new();
    assert!(arena.alloc(1).is_ok());
    assert!(arena.alloc(2).is_ok());
    assert_eq!(arena.alloc(3), Err(3));
}

#[test]
fn arena_debug_lists_allocated_elements() {
    let mut arena: Arena<i32, 8> = Arena::new();
    arena.alloc(1).unwrap();
    arena.alloc(2).unwrap();
    assert_eq!(format!("{:?}", arena), "[1, 2]");
}
