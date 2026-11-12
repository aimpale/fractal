// Unresolved same-name call: it must appear as UNKNOWN, not as a consumer.
pub fn orphan() -> u64 {
    charge()
}
