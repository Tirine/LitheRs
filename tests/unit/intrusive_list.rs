use crate::utils::intrusive_list::IntrusiveList;

#[test]
fn intrusive_list_basic_operations() {
    let mut list: IntrusiveList<&str, 5> = IntrusiveList::new();
    assert!(list.is_empty());
    assert_eq!(list.len(), 0);
    assert_eq!(list.capacity(), 5);

    let _a = list.push_back("a").unwrap();
    let _b = list.push_back("b").unwrap();
    let _c = list.push_front("c").unwrap();
    assert_eq!(list.len(), 3);

    assert_eq!(list.front(), Some(&"c"));
    assert_eq!(list.back(), Some(&"b"));

    assert_eq!(list.pop_front(), Some("c"));
    assert_eq!(list.pop_front(), Some("a"));
    assert_eq!(list.pop_front(), Some("b"));
    assert_eq!(list.pop_front(), None);
    assert!(list.is_empty());
}

#[test]
fn intrusive_list_remove_specific_node() {
    let mut list: IntrusiveList<i32, 5> = IntrusiveList::new();
    let a = list.push_back(10).unwrap();
    let b = list.push_back(20).unwrap();
    let _c = list.push_back(30).unwrap();

    assert_eq!(list.remove(b), Some(20));
    assert_eq!(list.len(), 2);
    assert_eq!(list.front(), Some(&10));
    assert_eq!(list.back(), Some(&30));

    assert_eq!(list.remove(a), Some(10));
    assert_eq!(list.len(), 1);
    assert_eq!(list.front(), Some(&30));
    assert_eq!(list.back(), Some(&30));
    assert_eq!(list.remove(a), None); // double remove is a no-op
}

#[test]
fn intrusive_list_out_of_capacity() {
    let mut list: IntrusiveList<i32, 2> = IntrusiveList::new();
    assert!(list.push_back(1).is_ok());
    assert!(list.push_back(2).is_ok());
    assert_eq!(list.push_back(3), Err(3));
}
