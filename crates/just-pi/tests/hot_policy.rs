use std::time::{Duration, Instant};

use just_pi::HotProcessPolicy;

#[test]
fn public_hot_policy_defaults_to_two_and_plans_evictions() {
    let now = Instant::now();
    let mut policy = HotProcessPolicy::default();
    assert_eq!(policy.max_hot(), 2);
    assert!(policy.admit("a", now).is_empty());
    assert!(policy.admit("b", now + Duration::from_secs(1)).is_empty());
    let evicted = policy.admit("c", now + Duration::from_secs(2));
    assert_eq!(evicted, vec!["a".to_owned()]);
    assert_eq!(policy.hot_count(), 2);
    assert!(policy.is_hot("c"));
    let idle = policy.collect_idle(now + Duration::from_secs(1000));
    assert_eq!(idle.len(), 2);
    assert_eq!(policy.hot_count(), 0);
}
