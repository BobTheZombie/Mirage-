//! Bounded FIFO for scheduler-serviced kernel work. Payload storage belongs
//! to the consumer; this queue owns slot admission, age and retirement.
//! No allocation, IRQ dependency or architecture-specific execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeferredWorkQueue<const N: usize> {
    head: usize,
    len: usize,
    admitted_at: [u128; N],
}
impl<const N: usize> DeferredWorkQueue<N> {
    pub const fn new() -> Self {
        Self { head: 0, len: 0, admitted_at: [0; N] }
    }
    pub const fn len(&self) -> usize { self.len }
    pub const fn is_empty(&self) -> bool { self.len == 0 }
    pub const fn is_full(&self) -> bool { self.len == N }
    pub fn front(&self) -> Option<usize> {
        if self.is_empty() { None } else { Some(self.head) }
    }
    pub fn back(&self) -> Option<usize> {
        if self.is_empty() { None } else { Some((self.head + self.len - 1) % N) }
    }
    pub fn admit(&mut self, now_ns: u128) -> Option<usize> {
        if self.is_full() { return None; }
        let slot = (self.head + self.len) % N;
        self.admitted_at[slot] = now_ns;
        self.len += 1;
        Some(slot)
    }
    pub fn due(&self, now_ns: u128, max_age_ns: u128) -> bool {
        self.front().is_some_and(|slot|
            self.is_full() || now_ns.saturating_sub(self.admitted_at[slot]) >= max_age_ns)
    }
    /// Retire only after the consumer confirms successful completion.
    pub fn retire(&mut self) -> Option<usize> {
        let slot = self.front()?;
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(slot)
    }
}
impl<const N: usize> Default for DeferredWorkQueue<N> {
    fn default() -> Self { Self::new() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fifo_pressure_deadline_and_wrap() {
        let mut q = DeferredWorkQueue::<2>::new();
        assert_eq!(q.admit(10), Some(0));
        assert!(!q.due(9, 100));
        assert!(!q.due(109, 100));
        assert!(q.due(110, 100));
        assert_eq!(q.admit(20), Some(1));
        assert!(q.due(20, 100));
        assert_eq!(q.admit(30), None);
        assert_eq!(q.retire(), Some(0));
        assert_eq!(q.admit(30), Some(0));
        assert_eq!(q.back(), Some(0));
        assert_eq!(q.retire(), Some(1));
        assert_eq!(q.retire(), Some(0));
        assert_eq!(q.retire(), None);
        assert!(!q.due(u128::MAX, 0));
    }
    #[test]
    fn zero_capacity_rejects_admission() {
        let mut q = DeferredWorkQueue::<0>::new();
        assert_eq!(q.admit(0), None);
        assert_eq!(q.retire(), None);
    }
}
