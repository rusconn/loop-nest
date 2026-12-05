/// A loop region in sample positions: `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopRegion {
    pub start: u64,
    pub end: u64,
}

impl LoopRegion {
    #[must_use]
    pub fn new(start: u64, end: u64) -> Option<Self> {
        if start < end {
            Some(Self { start, end })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_start_before_end() {
        assert!(LoopRegion::new(10, 20).is_some());
        assert!(LoopRegion::new(20, 20).is_none());
        assert!(LoopRegion::new(30, 20).is_none());
    }
}
