use super::*;

    #[test]
    fn evicts_oldest_when_at_capacity() {
        let mut cache = SignatureCache::with_capacity(2);
        cache.insert("a".into(), "1".into());
        cache.insert("b".into(), "2".into());
        cache.insert("c".into(), "3".into());
        assert_eq!(cache.len(), 2);
        assert!(!cache.contains_key("a"));
        assert_eq!(cache.get("b").map(String::as_str), Some("2"));
        assert_eq!(cache.get("c").map(String::as_str), Some("3"));
    }

    #[test]
    fn reinsert_refreshes_recency() {
        let mut cache = SignatureCache::with_capacity(2);
        cache.insert("a".into(), "1".into());
        cache.insert("b".into(), "2".into());
        // Refresh "a"; now "b" is oldest.
        cache.insert("a".into(), "updated".into());
        cache.insert("c".into(), "3".into());
        assert_eq!(cache.get("a").map(String::as_str), Some("updated"));
        assert!(!cache.contains_key("b"));
        assert_eq!(cache.get("c").map(String::as_str), Some("3"));
    }

    #[test]
    fn snapshot_and_restore_roundtrip() {
        let mut cache = SignatureCache::with_capacity(4);
        cache.insert("a".into(), "1".into());
        cache.insert("b".into(), "2".into());
        let snap = cache.snapshot();

        let mut restored = SignatureCache::new();
        restored.restore(&snap);
        assert_eq!(restored.len(), 2);
        assert_eq!(restored.get("a").map(String::as_str), Some("1"));
        assert_eq!(restored.get("b").map(String::as_str), Some("2"));
    }

    #[test]
    fn restore_enforces_capacity_bound() {
        let mut restored = SignatureCache::with_capacity(2);
        let mut snap = HashMap::new();
        snap.insert("a".into(), "1".into());
        snap.insert("b".into(), "2".into());
        snap.insert("c".into(), "3".into());
        restored.restore(&snap);
        // The bound holds regardless of HashMap iteration order (which decides
        // which single entry is evicted).
        assert_eq!(restored.len(), 2);
        let mut seen = 0;
        for (key, value) in restored.iter() {
            match key.as_str() {
                "a" => assert_eq!(value, "1"),
                "b" => assert_eq!(value, "2"),
                "c" => assert_eq!(value, "3"),
                other => panic!("unexpected key {other}"),
            }
            seen += 1;
        }
        assert_eq!(seen, 2);
    }
