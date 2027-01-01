#[kani::proof]
fn min_is_ordered() {
    let left: u64 = kani::any();
    let right: u64 = kani::any();
    let minimum = left.min(right);
    assert!(minimum <= left && minimum <= right);
}
