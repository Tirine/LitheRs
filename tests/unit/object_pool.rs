use crate::utils::object_pool::ObjectPool;

#[test]
fn object_pool_basic_operations() {
    let mut pool: ObjectPool<String, 3> = ObjectPool::new();
    assert!(pool.is_empty());
    assert_eq!(pool.len(), 0);
    assert_eq!(pool.capacity(), 3);

    let k1 = pool.alloc("one".to_string()).unwrap();
    let k2 = pool.alloc("two".to_string()).unwrap();
    let k3 = pool.alloc("three".to_string()).unwrap();
    assert!(pool.is_full());

    assert_eq!(pool.alloc("four".to_string()), Err("four".to_string()));

    assert_eq!(pool.get(k1), Some(&"one".to_string()));
    pool.get_mut(k1).unwrap().push('!');
    assert_eq!(pool.get(k1), Some(&"one!".to_string()));

    assert_eq!(pool.dealloc(k2), Some("two".to_string()));
    assert_eq!(pool.len(), 2);
    assert!(!pool.is_full());

    let k4 = pool.alloc("four".to_string()).unwrap();
    assert_eq!(pool.get(k4), Some(&"four".to_string()));
    assert_eq!(pool.get(k3), Some(&"three".to_string()));
}

#[test]
fn object_pool_clear() {
    let mut pool: ObjectPool<i32, 4> = ObjectPool::new();
    pool.alloc(10).unwrap();
    pool.alloc(20).unwrap();
    assert_eq!(pool.len(), 2);

    pool.clear();
    assert!(pool.is_empty());
    assert_eq!(pool.capacity(), 4);

    let k = pool.alloc(42).unwrap();
    assert_eq!(pool.get(k), Some(&42));
}

#[test]
fn object_pool_debug_lists_only_allocated_objects() {
    let mut pool: ObjectPool<i32, 4> = ObjectPool::new();
    let key = pool.alloc(10).unwrap();
    pool.alloc(20).unwrap();
    pool.dealloc(key);
    let s = format!("{:?}", pool);
    assert!(s.contains("20"));
    assert!(!s.contains("10"));
}
